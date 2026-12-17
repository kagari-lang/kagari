use std::{mem, sync::Arc};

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
        Allocation, CallSite, CallTarget, Constructor, ConstructorKind, EnumOp, EnumPayload,
        InstalledOp, Intrinsic, JitBody, JitEntry, JitImage, JitInstruction, JitSlot,
        ScalarTerminator, TagStorage,
    },
    roots::LocalRoots,
};

use crate::{
    compact::jit::{
        JitPreparationConfig, JitPreparationError, PublishedJit, TieredStats, tier::Tiered,
    },
    heap::{GcHeap, storage::NativeTail},
    native::{
        array::PreparedBuffer,
        binding::{
            NativeInvoker, PreparedNativeCall, PreparedNativeResult, PreparedRefResult,
            ScalarPrimitive,
        },
    },
    vm::native::guard::GuardOperation,
};

use super::{
    BodyIndex, LinkError, PreparedFunc, SlotPlan,
    aggregate::{AggregateSite, direct_ordinal},
    aot::AotMount,
    native::NativeDispatch,
    poll,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeTier {
    Jit,
    Aot,
}

/// A single publication lookup pins the metadata and code to the same batch.
pub(crate) struct NativeEntry<'a> {
    pub tier: NativeTier,
    pub image: &'a JitImage,
    pub entry: &'a JitEntry,
}

#[derive(Debug)]
pub(crate) enum CompiledCode {
    Bytecode,
    Jit(PublishedJit),
    Tiered(Tiered),
    // A raw successor has no native code of its own, but exact leases in its
    // lineage can still enter old AOT bodies.
    Aot(Option<AotMount>),
}

impl CompiledCode {
    pub(crate) fn dispatch_enabled(&self) -> bool {
        !matches!(self, Self::Bytecode)
    }

    pub(crate) fn is_jit(&self) -> bool {
        matches!(self, Self::Jit(_) | Self::Tiered(_))
    }

    pub(crate) fn requires_aot_entry(&self) -> bool {
        matches!(self, Self::Aot(Some(mount)) if mount.require_entry)
    }

    pub(crate) fn entry(&self, index: BodyIndex, epoch: u64) -> Option<NativeEntry<'_>> {
        let tier = match self {
            Self::Bytecode => return None,
            Self::Jit(_) | Self::Tiered(_) => NativeTier::Jit,
            Self::Aot(_) => NativeTier::Aot,
        };
        let image = self.image(index, epoch)?;
        Some(NativeEntry {
            tier,
            image,
            entry: image.entry(index.index() as usize)?,
        })
    }

    pub(crate) fn code_bytes(&self) -> usize {
        match self {
            Self::Tiered(tiered) => tiered.code_bytes(),
            Self::Jit(code) => code.image.code_bytes(),
            Self::Aot(Some(mount)) => mount.image.code_bytes(),
            Self::Bytecode | Self::Aot(None) => 0,
        }
    }

    pub(crate) fn stats(&self) -> Option<TieredStats> {
        match self {
            Self::Tiered(tiered) => Some(tiered.stats()),
            _ => None,
        }
    }

    fn image(&self, index: BodyIndex, epoch: u64) -> Option<&JitImage> {
        match self {
            Self::Bytecode => None,
            Self::Tiered(tiered) => tiered.image(index.index() as usize, epoch),
            Self::Jit(code) => Some(&code.image),
            Self::Aot(mount) => Some(&mount.as_ref()?.image),
        }
    }
}

pub(super) enum CodePreparation<'a> {
    Jit(&'a JitPreparationConfig),
    Aot(Option<AotMount>),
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

    /// Each synchronous body owns one map for every engine. Borrow the
    /// projection's or mounted entry's map when already available.
    pub(super) fn local_roots(
        &self,
        product: &VerifiedCompactProgram,
        projected: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<Vec<Option<Arc<LocalRoots>>>, LinkError> {
        let mut maps = Vec::with_capacity(product.program().functions.len());
        for (i, body) in product.program().functions.iter().enumerate() {
            poll(cancel)?;
            let wire = FunctionRef::new(i);
            if body.refs.is_empty() || body.is_async {
                maps.push(None);
                continue;
            }
            let prepared = match self {
                Self::Aot(Some(mount)) => mount.image.entry(i).and_then(JitEntry::local_roots),
                _ => projected
                    .get(i)
                    .and_then(Option::as_ref)
                    .and_then(|body| body.ssa.local_roots.as_ref())
                    .map(|facts| &facts.map),
            };
            maps.push(if let Some(map) = prepared {
                Some(Arc::clone(map))
            } else {
                product
                    .local_roots(wire, cancel)
                    .map_err(|_| LinkError::Cancelled)?
            });
        }
        Ok(maps)
    }

    pub(super) fn prepare(
        self,
        bodies: &mut Vec<Option<JitBody>>,
        entry: Option<FunctionRef>,
        cancel: &CancellationToken,
    ) -> Result<(CompiledCode, JitPreparationConfig), LinkError> {
        match self {
            Self::Aot(mount) => Ok((CompiledCode::Aot(mount), JitPreparationConfig::default())),
            Self::Jit(config) => {
                if let Some(queue) = config.worker() {
                    return Ok((
                        CompiledCode::Tiered(Tiered::new(queue.clone(), mem::take(bodies))),
                        config.clone(),
                    ));
                }
                let image = config
                    .prepare(bodies, entry, cancel)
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

    /// Only linked sites identify the installed primitive and the exact
    /// physical constructor representation.
    /// Keep the original call PC and outgoing banks for retained activations.
    pub(super) fn specialize(
        &self,
        projected: &mut [Option<JitBody>],
        bodies: &[PreparedFunc],
        slots: &SlotPlan,
        natives: &NativeDispatch,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        if !cfg!(all(target_pointer_width = "64", target_endian = "little")) {
            return Ok(());
        }
        // Eager callers already know same-batch targets. Tiered
        // callers may encounter any named slot in another batch.
        let tiered = matches!(self, Self::Jit(config) if config.worker().is_some());
        for (wire, (body, prepared)) in projected.iter_mut().zip(bodies).enumerate() {
            let Some(body) = body else { continue };
            body.export_leaf = slots.wire_to_stable[wire]
                .filter(|slot| tiered || slot.index() < slots.inherited)
                .map(|slot| slot.index() as u32);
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
                    ScalarTerminator::Trap { .. } | ScalarTerminator::NativeFailure { .. } => false,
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
                let mut failure = None;
                for (offset, op) in block.instructions.iter_mut().rev().enumerate() {
                    poll(cancel)?;
                    match *op {
                        JitInstruction::StaticRoot {
                            pc, ref mut slot, ..
                        } => {
                            // Only the supplier knows the stable actor slot.
                            *slot = Some(prepared.instruction(pc).index());
                        }
                        JitInstruction::Construct(site) => {
                            if let ConstructorKind::Variant(tag) = site.kind
                                && matches!(
                                    prepared.aggregate_site(
                                        prepared.instruction(site.pc as usize).extension().bits()
                                    ),
                                    AggregateSite::DirectRef
                                )
                            {
                                debug_assert!(!site.requires_host_check);
                                *op = JitInstruction::Enum {
                                    pc: site.pc as usize,
                                    dst: site.dst,
                                    operation: EnumOp::Construct {
                                        tag,
                                        payload: EnumPayload::Root(site.args),
                                    },
                                };
                            } else if let Some(plan) = allocation(bodies, prepared, site) {
                                *op = JitInstruction::Allocate(Box::new(plan));
                            }
                        }
                        JitInstruction::Effect {
                            pc,
                            inputs: [JitSlot::Root(receiver), JitSlot::Empty, JitSlot::Empty],
                            output,
                        } => {
                            if let Some(read) = direct_read(prepared, pc as usize, receiver, output)
                            {
                                *op = read;
                            }
                        }
                        // Only ordinary direct calls select the adopted slot.
                        // Even a zero-capture closure has a defining image.
                        JitInstruction::Direct(ref mut site) if site.captures.is_none() => {
                            site.slot = slots.wire_to_stable[site.target];
                        }
                        JitInstruction::Dispatch(ref mut group) => {
                            for site in &mut group.arms {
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
                        }) if !EXECUTION_CANCELLATION => {
                            // Linking remaps the module import to its installed slot.
                            let pc = pc as usize;
                            let slot = prepared.instruction(pc).extension().function_target();
                            let linked = natives.get(slot);
                            if offset == 0
                                && let ScalarTerminator::Trap { pc: trap_pc } = block.terminator
                                && matches!(linked.invoker, NativeInvoker::Failure(_))
                                && matches!(linked.result, PreparedNativeResult::Never)
                            {
                                failure = Some(ScalarTerminator::NativeFailure { pc, trap_pc });
                            } else if let Some(kind) = linked.primitive(slot, result, &mut leaves) {
                                *op = JitInstruction::Primitive { pc, kind, args };
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(end) = failure {
                    block.instructions.pop();
                    block.terminator = end;
                }
                if returns {
                    guaranteed = Some(guaranteed.unwrap_or(leaves).min(leaves));
                }
            }
        }
        Ok(())
    }
}

// Only the original enum opcodes have a relocated ordinal in the C byte.
// Keep the projected SSA names, including for a guarded payload miss.
fn direct_read(
    body: &PreparedFunc,
    pc: usize,
    receiver: u32,
    output: JitSlot,
) -> Option<JitInstruction> {
    let instruction = body.instruction(pc);
    let (dst, operation) = match (instruction.opcode(), output) {
        (Opcode::GetEnumPayloadRef, JitSlot::Root(dst))
            if direct_ordinal(&instruction).is_some() =>
        {
            (dst, EnumOp::Direct { receiver })
        }
        (Opcode::EnumTag | Opcode::TestEnumVariant, JitSlot::Scalar(dst)) => {
            let storage = TagStorage::Direct(direct_ordinal(&instruction)?);
            let expected = match AggregateSite::tag(&instruction) {
                AggregateSite::TestVariant { expected, .. } => Some(expected),
                _ => None,
            };
            (
                dst,
                EnumOp::Tag {
                    receiver,
                    storage,
                    expected,
                },
            )
        }
        _ => return None,
    };
    Some(JitInstruction::Enum { pc, dst, operation })
}

impl PreparedNativeCall {
    fn primitive(&self, slot: u32, result: JitSlot, leaves: &mut usize) -> Option<InstalledOp> {
        Some(match (&self.invoker, result) {
            (
                NativeInvoker::StringSlice(_)
                | NativeInvoker::Buffer(PreparedBuffer {
                    operation: BufferMethod::New,
                    ..
                }),
                JitSlot::Root(dst),
            ) if matches!(
                self.result,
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
                if self.result.ordering_leaf().is_some() =>
            {
                InstalledOp::NativeLeaf {
                    slot,
                    dst: Some(dst),
                }
            }
            (NativeInvoker::Sqrt(width), JitSlot::Scalar(dst)) => {
                InstalledOp::Intrinsic(Intrinsic::Sqrt(*width), dst)
            }
            (NativeInvoker::Scalar(kind), JitSlot::Scalar(dst)) => match kind {
                ScalarPrimitive::StringLength | ScalarPrimitive::ArrayLength => {
                    InstalledOp::Intrinsic(Intrinsic::Length, dst)
                }
                ScalarPrimitive::Read(element) => InstalledOp::ReadScalar(*element, dst),
            },
            (NativeInvoker::Guard(operation), JitSlot::Empty)
                if matches!(self.result, PreparedNativeResult::Unit) =>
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
                    ) if matches!(self.result, PreparedNativeResult::Unit) => {
                        InstalledOp::NativeLeaf { slot, dst: None }
                    }
                    (BufferMethod::Capacity, _, JitSlot::Scalar(dst)) => {
                        InstalledOp::Intrinsic(Intrinsic::Length, dst)
                    }
                    (BufferMethod::Read, ArrayKind::Ref, JitSlot::Root(dst)) => {
                        InstalledOp::ReadRoot(dst)
                    }
                    (_, ArrayKind::Unit | ArrayKind::Never, _) => return None,
                    (BufferMethod::Read, element, JitSlot::Scalar(dst))
                        if element != ArrayKind::Ref =>
                    {
                        InstalledOp::ReadScalar(element, dst)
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
    site: Constructor,
) -> Option<Allocation> {
    let roots = usize::from(site.args.roots);
    let scalars = usize::from(site.args.scalars.count);
    if roots + scalars > Allocation::MAX_INPUTS {
        return None;
    }
    let tail = match site.kind {
        ConstructorKind::Struct => NativeTail::Struct(body.epoch()),
        ConstructorKind::Variant(tag) => NativeTail::Variant(tag),
        ConstructorKind::RefArray => NativeTail::RefArray,
        // The verifier distinguished generated entries from named values.
        // Only a generated entry has a capture layout (even when empty)
        // and can pin the wire body. Named values need ordinary selection.
        // A cancellable Host walk still uses the original operation.
        ConstructorKind::Closure(wire) if !EXECUTION_CANCELLATION => {
            let target = bodies.get(wire.index())?;
            let captures = target.closure_captures?;
            debug_assert_eq!(captures, [roots, scalars]);
            NativeTail::Closure(BodyIndex::from_wire(wire), target.closure_tag)
        }
        ConstructorKind::Closure(_) | ConstructorKind::ScalarArray | ConstructorKind::Tuple => {
            return None;
        }
    };
    Some(Allocation {
        site: Constructor {
            requires_host_check: site.requires_host_check && roots != 0,
            ..site
        },
        layout: GcHeap::native_layout(tail, [roots, scalars])?,
    })
}
