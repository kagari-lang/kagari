use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit::{CallPolicy, project_image},
    verify::VerifiedCompactProgram,
    word::{Opcode, ResultSlot},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::native::BufferMethod,
    heap::ArrayKind,
    ids::FunctionRef,
    jit::{Allocation, InstalledOp, JitBody, JitEntry, JitImage, JitInstruction, ScalarPrimitive},
};

use crate::{
    compact::jit::{JitPreparationConfig, JitPreparationError, TieredStats, tier::Tiered},
    heap::{GcHeap, storage::NativeTail},
    native::{
        array::PreparedBuffer,
        binding::{NativeInvoker, PreparedNativeResult, PreparedRefResult},
    },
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
            let clear = prepared.bank_extents[0] - prepared.local_refs;
            if clear > 16 {
                continue;
            }
            for op in body.blocks.iter_mut().flat_map(|b| &mut b.instructions) {
                poll(cancel)?;
                if let JitInstruction::Effect {
                    pc,
                    inputs: [None, None],
                    output: None,
                } = *op
                    && let Some(plan) = allocation(bodies, prepared, pc, clear as u8)
                {
                    *op = JitInstruction::Allocate(Box::new(plan));
                    continue;
                }
                // Fixed constructors observe heap pressure, but are not
                // cancellation points. Native calls keep their own polls.
                if EXECUTION_CANCELLATION {
                    continue;
                }
                let JitInstruction::CallWithBanks { pc, .. } = *op else {
                    continue;
                };
                let wire = prepared.instruction(pc);
                if wire.opcode() != Opcode::CallNative {
                    continue;
                }
                let slot = wire.extension().function_target();
                let linked = self.get(slot);
                let kind = match (&linked.invoker, wire.direct_result()) {
                    (
                        NativeInvoker::StringSlice(_)
                        | NativeInvoker::Buffer(PreparedBuffer {
                            operation: BufferMethod::New,
                            ..
                        }),
                        Some(ResultSlot::Ref(dst)),
                    ) if matches!(
                        linked.result,
                        PreparedNativeResult::Ref {
                            encoding: PreparedRefResult::Direct,
                            vtable: None
                        }
                    ) =>
                    {
                        InstalledOp::NativeLeaf {
                            slot,
                            dst: Some(dst),
                        }
                    }
                    (NativeInvoker::Sqrt(width), Some(ResultSlot::Scalar(dst))) => {
                        InstalledOp::Sqrt(*width, dst)
                    }
                    (NativeInvoker::Scalar(kind), Some(ResultSlot::Scalar(dst))) => {
                        InstalledOp::Scalar(*kind, dst)
                    }
                    (NativeInvoker::Buffer(buffer), Some(result)) => {
                        match (buffer.operation, buffer.kind, result) {
                            (
                                BufferMethod::Copy
                                | BufferMethod::Release
                                | BufferMethod::Swap
                                | BufferMethod::ShiftLeft,
                                _,
                                ResultSlot::Unit,
                            ) if matches!(linked.result, PreparedNativeResult::Unit) => {
                                InstalledOp::NativeLeaf { slot, dst: None }
                            }
                            (BufferMethod::Capacity, _, ResultSlot::Scalar(dst)) => {
                                InstalledOp::Scalar(ScalarPrimitive::ArrayLength, dst)
                            }
                            (BufferMethod::Read, ArrayKind::Ref, ResultSlot::Ref(dst)) => {
                                InstalledOp::ReadRoot(dst)
                            }
                            (_, ArrayKind::Unit | ArrayKind::Never, _) => continue,
                            (BufferMethod::Read, element, ResultSlot::Scalar(dst))
                                if element != ArrayKind::Ref =>
                            {
                                InstalledOp::Scalar(ScalarPrimitive::Read(element), dst)
                            }
                            (BufferMethod::Write, element, ResultSlot::Unit) => {
                                InstalledOp::Write(element)
                            }
                            _ => continue,
                        }
                    }
                    _ => continue,
                };
                *op = JitInstruction::Primitive {
                    pc,
                    kind,
                    receiver: wire.a(),
                    scalar_base: wire.b(),
                    first_out: prepared.local_refs as u32,
                    clear: clear as u8,
                };
            }
        }
        Ok(())
    }
}

fn allocation(
    bodies: &[PreparedFunc],
    body: &PreparedFunc,
    pc: usize,
    clear: u8,
) -> Option<Allocation> {
    let op = body.instruction(pc);
    let (counts, bases, dst, tail) = match op.opcode() {
        Opcode::MakeStruct | Opcode::MakeEnum => {
            let (tag, counts) = match body.aggregate_site(op.extension().bits()) {
                AggregateSite::Construct { tag, counts } => (tag, counts),
                AggregateSite::BoxEdge { tag } => (tag, [1, 0]),
                _ => return None,
            };
            let tail = if op.opcode() == Opcode::MakeStruct {
                NativeTail::Struct(body.epoch())
            } else {
                NativeTail::Variant(tag)
            };
            (counts, [op.a(), op.b()], op.c(), tail)
        }
        // Generated closures pin this exact body. The Host graph walk
        // can poll on captured edges when cancellation is enabled.
        Opcode::MakeClosure if !EXECUTION_CANCELLATION => {
            let ClosureTarget::Exact(target) =
                ClosureTarget::decode(op.extension().function_target())
            else {
                return None;
            };
            let counts = bodies.get(target.index() as usize)?.closure_captures?;
            (
                counts,
                [op.a(), op.b()],
                op.c(),
                NativeTail::Closure(target),
            )
        }
        Opcode::MakeArrayRef => (
            [op.extension().bits() as usize, 0],
            [op.b(), 0],
            op.a(),
            NativeTail::RefArray,
        ),
        _ => return None,
    };
    if counts[0] + counts[1] > 12 {
        return None;
    }
    let (request, header) = GcHeap::native_layout(tail, counts)?;
    Some(Allocation {
        pc,
        header,
        request,
        counts: counts.map(|n| n as u8),
        bases,
        dst,
        first_out: body.local_refs as u32,
        clear,
    })
}
