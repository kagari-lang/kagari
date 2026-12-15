use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit::{CallPolicy, project_image},
    verify::VerifiedCompactProgram,
    word::Opcode,
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::native::BufferMethod,
    heap::ArrayKind,
    ids::FunctionRef,
    jit::{
        Allocation, CallArgs, CallSite, CallTarget, InstalledOp, JitBody, JitEntry, JitImage,
        JitInstruction, JitSlot, ScalarPrimitive, ScalarSnapshot, ScalarTerminator,
    },
};

use crate::{
    compact::jit::{JitPreparationConfig, JitPreparationError, TieredStats, tier::Tiered},
    heap::{GcHeap, storage::NativeTail},
    native::{
        array::PreparedBuffer,
        binding::{NativeInvoker, PreparedNativeResult, PreparedRefResult},
    },
    vm::native::guard::GuardOperation,
};

use super::{
    BodyIndex, ClosureTarget, LinkError, PreparedFunc, aggregate::AggregateSite,
    native::NativeDispatch, poll,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeTier {
    Jit,
    Aot,
}

#[derive(Debug)]
pub(crate) enum CompiledCode {
    Bytecode,
    Jit(JitImage),
    Tiered(Tiered),
    AotRequired(JitImage),
    // A raw successor has no native code of its own, but exact leases in its
    // lineage can still enter old AOT bodies.
    AotFallback(Option<JitImage>),
}

impl CompiledCode {
    pub(crate) fn dispatch_enabled(&self) -> bool {
        !matches!(self, Self::Bytecode)
    }

    pub(crate) fn is_jit(&self) -> bool {
        matches!(self, Self::Jit(_) | Self::Tiered(_))
    }

    pub(crate) fn requires_aot_entry(&self) -> bool {
        matches!(self, Self::AotRequired(_))
    }

    pub(super) fn is_aot(&self) -> bool {
        matches!(self, Self::AotRequired(_) | Self::AotFallback(_))
    }

    pub(crate) fn entry(&self, index: BodyIndex, epoch: u64) -> Option<(NativeTier, &JitEntry)> {
        let tier = match self {
            Self::Bytecode => return None,
            Self::Jit(_) | Self::Tiered(_) => NativeTier::Jit,
            Self::AotRequired(_) | Self::AotFallback(_) => NativeTier::Aot,
        };
        Some((
            tier,
            self.image(index, epoch)?.entry(index.index() as usize)?,
        ))
    }

    pub(crate) fn code_bytes(&self) -> usize {
        match self {
            Self::Tiered(tiered) => tiered.code_bytes(),
            Self::Jit(image) | Self::AotRequired(image) | Self::AotFallback(Some(image)) => {
                image.code_bytes()
            }
            Self::Bytecode | Self::AotFallback(None) => 0,
        }
    }

    pub(crate) fn stats(&self) -> Option<TieredStats> {
        match self {
            Self::Tiered(tiered) => Some(tiered.stats()),
            _ => None,
        }
    }

    pub(crate) fn image(&self, index: BodyIndex, epoch: u64) -> Option<&JitImage> {
        match self {
            Self::Bytecode => None,
            Self::Tiered(tiered) => tiered.image(index.index() as usize, epoch),
            Self::Jit(image) | Self::AotRequired(image) => Some(image),
            Self::AotFallback(image) => image.as_ref(),
        }
    }
}

pub(super) enum CodePreparation<'a> {
    Jit(&'a JitPreparationConfig),
    AotMount {
        image: JitImage,
        require_entry: bool,
    },
    AotFallbackSuccessor,
}

impl CodePreparation<'_> {
    /// Project only when native preparation was requested. The seal can
    /// then move into the linker without retaining a second copy of KBC.
    pub(super) fn project(
        &self,
        product: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Vec<Option<JitBody>>, LinkError> {
        if !matches!(self, Self::Jit(config) if config.backend.is_some()) {
            return Ok(Vec::new());
        }
        let bodies = project_image(product, CallPolicy::Inline, cancel);
        cancel.check().map_err(|_| LinkError::Cancelled)?;
        bodies.map_err(|error| LinkError::Jit(JitPreparationError::Compile(error.to_string())))
    }

    pub(super) fn prepare(
        self,
        bodies: Vec<Option<JitBody>>,
        entry: Option<FunctionRef>,
        cancel: &CancellationToken,
    ) -> Result<(CompiledCode, JitPreparationConfig), LinkError> {
        match self {
            Self::AotMount {
                image,
                require_entry,
            } => {
                let code = if require_entry {
                    CompiledCode::AotRequired(image)
                } else {
                    CompiledCode::AotFallback(Some(image))
                };
                Ok((code, JitPreparationConfig::default()))
            }
            Self::AotFallbackSuccessor => Ok((
                CompiledCode::AotFallback(None),
                JitPreparationConfig::default(),
            )),
            Self::Jit(config) if !config.require_entry && config.queue.is_some() => {
                let queue = config.queue.clone().expect("configured worker");
                Ok((
                    CompiledCode::Tiered(Tiered::new(queue, bodies)),
                    config.clone(),
                ))
            }
            Self::Jit(config) => {
                let image =
                    config
                        .prepare(&bodies, entry, cancel)
                        .map_err(|error| match error {
                            JitPreparationError::Cancelled => LinkError::Cancelled,
                            error => LinkError::Jit(error),
                        })?;
                Ok((
                    image.map_or(CompiledCode::Bytecode, CompiledCode::Jit),
                    config.clone(),
                ))
            }
        }
    }
}

impl NativeDispatch {
    /// Only linked sites identify the installed primitive and the exact
    /// physical constructor representation.
    /// Keep the original call PC and outgoing banks for retained activations.
    pub(super) fn specialize(
        &self,
        projected: &mut [Option<JitBody>],
        bodies: &[PreparedFunc],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        if !cfg!(all(target_pointer_width = "64", target_endian = "little")) {
            return Ok(());
        }
        for (body, prepared) in projected.iter_mut().zip(bodies) {
            let Some(body) = body else { continue };
            // Installed primitives replay the original call through the bank ABI.
            let banked = body.banked();
            // A pending child can return without visiting Runtime. Match
            // acquisitions with distinct later releases in the same block.
            // Only a non-repeating entry may consume the surplus guaranteed
            // by every normal exit. Block zero is processed last.
            let mut guaranteed = None;
            for (index, block) in body.blocks.iter_mut().enumerate().rev() {
                poll(cancel)?;
                let returns = match block.terminator {
                    ScalarTerminator::Return { .. } => true,
                    ScalarTerminator::Jump { target, .. } if target != 0 => false,
                    ScalarTerminator::Branch { yes, no, .. } if yes != 0 && no != 0 => false,
                    ScalarTerminator::Trap { .. } => false,
                    _ => {
                        guaranteed = Some(0);
                        false
                    }
                };
                let mut leaves = if index == 0 {
                    guaranteed.unwrap_or(0)
                } else {
                    0
                };
                for op in block.instructions.iter_mut().rev() {
                    poll(cancel)?;
                    match *op {
                        JitInstruction::Effect {
                            pc,
                            inputs: [None, None],
                            output: None,
                        } => {
                            let wire = prepared.instruction(pc);
                            if wire.opcode() == Opcode::LoadStaticRef {
                                // The supplier's stable actor slot replaces the module-local
                                // index at link time. Static access requires a clean window.
                                *op = JitInstruction::StaticRoot {
                                    pc,
                                    slot: wire.index(),
                                    dst: wire.a(),
                                };
                            }
                        }
                        JitInstruction::Construct {
                            pc,
                            requires_host_check,
                            scalars,
                        } => {
                            if let Some(plan) =
                                allocation(bodies, prepared, pc, scalars, requires_host_check)
                            {
                                *op = JitInstruction::Allocate(Box::new(plan));
                            }
                        }
                        JitInstruction::Dispatch(ref mut group) => {
                            for site in group {
                                if let Some(inputs) = &mut site.captures {
                                    inputs.dispatch_tag = bodies[site.target].closure_tag;
                                }
                            }
                        }
                        // Native calls keep their own cancellation polls.
                        JitInstruction::Call(CallSite {
                            pc,
                            target: CallTarget::Native(_),
                            args,
                            result,
                            ..
                        }) if banked && !EXECUTION_CANCELLATION => {
                            // Linking remaps the module import to its installed slot.
                            let pc = pc as usize;
                            let slot = prepared.instruction(pc).extension().function_target();
                            if let Some(kind) = self.primitive(slot, result, &mut leaves) {
                                *op = JitInstruction::Primitive { pc, kind, args };
                            }
                        }
                        _ => {}
                    }
                }
                if returns {
                    guaranteed = Some(guaranteed.unwrap_or(leaves).min(leaves));
                }
            }
        }
        Ok(())
    }

    fn primitive(&self, slot: u32, result: JitSlot, leaves: &mut usize) -> Option<InstalledOp> {
        let linked = self.get(slot);
        Some(match (&linked.invoker, result) {
            (
                NativeInvoker::StringSlice(_)
                | NativeInvoker::Buffer(PreparedBuffer {
                    operation: BufferMethod::New,
                    ..
                }),
                JitSlot::Root(dst),
            ) if matches!(
                linked.result,
                PreparedNativeResult::Ref {
                    encoding: PreparedRefResult::Direct(_),
                    vtable: None
                }
            ) =>
            {
                InstalledOp::NativeLeaf {
                    slot,
                    dst: Some(dst),
                }
            }
            (NativeInvoker::StringCompare, JitSlot::Root(dst))
                if linked.result.ordering_leaf().is_some() =>
            {
                InstalledOp::NativeLeaf {
                    slot,
                    dst: Some(dst),
                }
            }
            (NativeInvoker::Sqrt(width), JitSlot::Scalar(dst)) => InstalledOp::Sqrt(*width, dst),
            (NativeInvoker::Scalar(kind), JitSlot::Scalar(dst)) => InstalledOp::Scalar(*kind, dst),
            (NativeInvoker::Guard(operation), JitSlot::Empty)
                if matches!(linked.result, PreparedNativeResult::Unit) =>
            {
                match operation {
                    GuardOperation::Leave => *leaves += 1,
                    GuardOperation::Probe | GuardOperation::Exclusive => {
                        *leaves = leaves.checked_sub(1)?;
                    }
                }
                InstalledOp::NativeLeaf { slot, dst: None }
            }
            (NativeInvoker::Buffer(buffer), result) => {
                match (buffer.operation, buffer.kind, result) {
                    (
                        BufferMethod::Copy
                        | BufferMethod::Release
                        | BufferMethod::Swap
                        | BufferMethod::ShiftLeft,
                        _,
                        JitSlot::Empty,
                    ) if matches!(linked.result, PreparedNativeResult::Unit) => {
                        InstalledOp::NativeLeaf { slot, dst: None }
                    }
                    (BufferMethod::Capacity, _, JitSlot::Scalar(dst)) => {
                        InstalledOp::Scalar(ScalarPrimitive::ArrayLength, dst)
                    }
                    (BufferMethod::Read, ArrayKind::Ref, JitSlot::Root(dst)) => {
                        InstalledOp::ReadRoot(dst)
                    }
                    (_, ArrayKind::Unit | ArrayKind::Never, _) => return None,
                    (BufferMethod::Read, element, JitSlot::Scalar(dst))
                        if element != ArrayKind::Ref =>
                    {
                        InstalledOp::Scalar(ScalarPrimitive::Read(element), dst)
                    }
                    (BufferMethod::Write, element, JitSlot::Empty) => InstalledOp::Write(element),
                    _ => return None,
                }
            }
            _ => return None,
        })
    }
}

fn allocation(
    bodies: &[PreparedFunc],
    body: &PreparedFunc,
    pc: usize,
    scalars: ScalarSnapshot,
    requires_host_check: bool,
) -> Option<Allocation> {
    let op = body.instruction(pc);
    // The verified snapshot supplies the scalar tail for the reservation,
    // the stores and any reconstruction on a miss.
    let (roots, ref_base, dst, tail) = match op.opcode() {
        Opcode::MakeStruct | Opcode::MakeEnum => {
            let (tag, roots) = match body.aggregate_site(op.extension().bits()) {
                AggregateSite::Construct { tag, counts } => (tag, counts[0]),
                AggregateSite::BoxEdge { tag } => (tag, 1),
                _ => return None,
            };
            let tail = if op.opcode() == Opcode::MakeStruct {
                NativeTail::Struct(body.epoch())
            } else {
                NativeTail::Variant(tag)
            };
            (roots, op.a(), op.c(), tail)
        }
        // Generated closures pin this exact body. The Host graph walk
        // can poll on captured edges when cancellation is enabled.
        Opcode::MakeClosure if !EXECUTION_CANCELLATION => {
            let ClosureTarget::Exact(target) =
                ClosureTarget::decode(op.extension().function_target())
            else {
                return None;
            };
            let target_body = bodies.get(target.index() as usize)?;
            (
                target_body.closure_captures?[0],
                op.a(),
                op.c(),
                NativeTail::Closure(target, target_body.closure_tag),
            )
        }
        Opcode::MakeArrayRef => (
            op.extension().bits() as usize,
            op.b(),
            op.a(),
            NativeTail::RefArray,
        ),
        _ => return None,
    };
    let count = usize::from(scalars.count);
    if roots + count > Allocation::MAX_INPUTS {
        return None;
    }
    let (request, header) = GcHeap::native_layout(tail, [roots, count])?;
    Some(Allocation {
        pc,
        requires_host_check: requires_host_check && roots != 0,
        header,
        request,
        args: CallArgs {
            ref_base: ref_base as u16,
            roots: roots as u16,
            scalars,
        },
        dst,
    })
}
