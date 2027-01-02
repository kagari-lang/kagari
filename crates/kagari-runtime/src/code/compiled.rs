mod extents;
mod product;

use std::{
    cmp::Ordering,
    collections::HashSet,
    panic,
    sync::Arc,
    thread::{self, Builder},
};

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_bytecode::{
    native::{jit::ProjectionFacts, scalar::ProjectionError},
    verify::{VerifiedCompactParts, VerifiedCompactProgram, layout::EnumStorage},
};
#[cfg(feature = "jit-call-controls")]
use kagari_exec::jit::timing;
use kagari_exec::{
    declarations::native::BufferMethod,
    heap::ArrayKind,
    ids::FunctionRef,
    jit::{
        Allocation, CallSite, CallTarget, Constructor, ConstructorKind, InstalledOp, JitBody,
        JitInstruction, JitSlot, JitTargets, LeafExport, NativeSsa, ScalarTerminator,
    },
    layout::{storage::StorageLayouts, transport::ScalarGroup},
    native_bundle::UpdateMode,
};

use crate::{
    compact::jit::{
        CompileInput, EntryRejection, JitMode, JitPreparationConfig, JitPreparationError,
        TieredStats,
        tier::{Changes, JitCache, MachineCode},
    },
    heap::{GcHeap, GcSlot, storage::NativeTail},
    native::binding::{NativeInvoker, PreparedNativeCall, PreparedNativeResult, PreparedRefResult},
    vm::native::guard::GuardOperation,
};

use self::extents::Extents;
use super::{
    BodyIndex, LinkError, PreparedFunc, ProgramImage, SlotPlan, Unit, WireSlots,
    aot::AotMount,
    interfaces::InterfaceTables,
    native::{NativeDispatch, NativeProviders},
    patch::ChangedFacts,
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
    pub code: &'a MachineCode,
    pub current: bool,
    pub rebound: Option<&'a MachineCode>,
}

#[derive(Debug)]
pub(crate) enum CompiledCode {
    Bytecode,
    Jit(JitCache),
    // A raw successor has no native code of its own, but exact leases in its
    // lineage can still enter old AOT bodies.
    Aot(Option<AotMount>),
}

impl CompiledCode {
    pub(crate) fn dispatch_enabled(&self) -> bool {
        !matches!(self, Self::Bytecode)
    }

    pub(crate) fn is_jit(&self) -> bool {
        matches!(self, Self::Jit(_))
    }

    pub(crate) fn current_aot(&self, code: &MachineCode) -> bool {
        matches!(
            self,
            Self::Aot(Some(mount))
                if mount.updates == UpdateMode::Reloadable && Arc::ptr_eq(&mount.batch, &code.batch)
        )
    }

    pub(crate) fn requires_aot_entry(&self) -> bool {
        matches!(self, Self::Aot(Some(mount)) if mount.require_entry)
    }

    pub(crate) fn backend(&self) -> Option<&JitCache> {
        match self {
            Self::Jit(tier) => Some(tier),
            _ => None,
        }
    }

    pub(crate) fn code_bytes(&self) -> usize {
        match self {
            Self::Jit(code) => code.code_bytes(),
            Self::Aot(Some(mount)) => mount.batch.image.code_bytes(),
            Self::Bytecode | Self::Aot(None) => 0,
        }
    }

    pub(crate) fn stats(&self) -> Option<TieredStats> {
        match self {
            Self::Jit(cache) if !cache.eager() => Some(cache.stats()),
            _ => None,
        }
    }
}

pub(super) struct NativeLink<'a> {
    pub(super) id: u64,
    pub(super) units: &'a [Arc<Unit>],
    pub(super) slots: &'a WireSlots,
    pub(super) entry: Option<FunctionRef>,
    pub(super) image: &'a ProgramImage,
    pub(super) changes: Option<ChangedFacts>,
    pub(super) base: Option<&'a JitCache>,
}

impl From<JitPreparationError> for LinkError {
    fn from(error: JitPreparationError) -> Self {
        match error {
            JitPreparationError::Cancelled => Self::Cancelled,
            error => Self::Jit(error),
        }
    }
}

pub(super) enum CodePreparation<'a> {
    Jit(&'a JitPreparationConfig),
    Aot(Option<AotMount>),
}

impl From<Cancelled> for LinkError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

impl From<ProjectionError> for LinkError {
    fn from(error: ProjectionError) -> Self {
        match error {
            ProjectionError::Cancelled => Self::Cancelled,
            ProjectionError::Roots(error) => Self::RootPreparation(error),
            ProjectionError::Allocation(what) => Self::Allocation(what),
            ProjectionError::Unsupported { function, reason } => {
                Self::Jit(JitPreparationError::UnsupportedEntry(
                    EntryRejection::Projection { function, reason },
                ))
            }
            ProjectionError::Function(_) => {
                Self::Jit(JitPreparationError::Compile(error.to_string()))
            }
        }
    }
}

impl CodePreparation<'_> {
    pub(super) fn bind(
        &self,
        product: VerifiedCompactProgram,
        providers: &NativeProviders<'_>,
        named: &HashSet<FunctionRef>,
        cancel: &CancellationToken,
    ) -> Result<(VerifiedCompactParts, (SlotPlan, ProjectionFacts)), LinkError> {
        let jit = match self {
            Self::Jit(config) => config.projection(product.program().entry),
            Self::Aot(_) => None,
        };
        let aot = match self {
            Self::Aot(Some(mount)) => Some(&mount.batch.image),
            _ => None,
        };
        product.prepare_for_link(
            providers.has_buffer(),
            jit.is_some(),
            named,
            cancel,
            |product| {
                let patchable = self.patchable();
                let scope = match self {
                    Self::Aot(Some(mount)) => Some(&mount.scope),
                    _ => None,
                };
                let slots = || {
                    SlotPlan::new(
                        product,
                        patchable,
                        scope,
                        providers.library_modules(),
                        cancel,
                    )
                };
                let project = || {
                    #[cfg(feature = "jit-call-controls")]
                    let _projection = timing::span("projection");
                    ProjectionFacts::prepare(product, jit, aot, cancel)
                };
                // The portable directory and native projection borrow the same seal.
                // Join before consuming it. The compiler queue may be blocked by
                // another installation and cannot be part of this join.
                if matches!(self, Self::Jit(config) if config.mode() == Some(JitMode::Tiered)) {
                    thread::scope(|scope| {
                        let Ok(job) = Builder::new().spawn_scoped(scope, slots) else {
                            return Ok((slots()?, project()?));
                        };
                        let projection = project();
                        let plan = job
                            .join()
                            .unwrap_or_else(|cause| panic::resume_unwind(cause));
                        Ok((plan?, projection?))
                    })
                } else {
                    Ok((slots()?, project()?))
                }
            },
        )
    }

    fn patchable(&self) -> bool {
        !matches!(self, Self::Aot(Some(code)) if code.updates == UpdateMode::Static)
    }

    pub(super) fn native(&self) -> bool {
        matches!(self, Self::Jit(config) if config.mode().is_some())
            || matches!(self, Self::Aot(Some(_)))
    }

    pub(super) fn prepare(
        self,
        mut bodies: Vec<Option<JitBody>>,
        link: NativeLink<'_>,
        cancel: &CancellationToken,
    ) -> Result<(CompiledCode, Option<Changes>), LinkError> {
        let (config, mode) = match self {
            Self::Aot(mut mount) => {
                if let Some(code) = &mut mount {
                    Arc::get_mut(&mut code.batch)
                        .expect("unpublished AOT batch")
                        .bind_aot(link.slots);
                    for (i, unit) in link.units.iter().enumerate() {
                        poll(cancel)?;
                        if code.batch.image.entry(i).is_some() {
                            let body = unit.body(BodyIndex::new(i as u32)).expect("mounted body");
                            body.aot
                                .set(Box::new(MachineCode::mounted(&code.batch, i)))
                                .unwrap();
                        }
                    }
                }
                return Ok((CompiledCode::Aot(mount), None));
            }
            Self::Jit(config) => match config.mode() {
                None => return Ok((CompiledCode::Bytecode, None)),
                Some(mode) => (config, mode),
            },
        };
        if config.require_entry && link.entry.is_none() && link.base.is_none() {
            return Err(JitPreparationError::UnsupportedEntry(EntryRejection::Missing).into());
        }
        let target_end = bodies.len();
        if let Some(base) = link.base {
            base.link_references(&mut bodies, link.slots, link.image, cancel)?;
            if mode == JitMode::Eager {
                base.expand(&mut bodies, link.image, cancel)?;
            }
        }
        let image = if mode == JitMode::Tiered {
            None
        } else {
            Some((
                CompileInput {
                    targets: JitTargets::Eager(target_end),
                    bodies: &bodies,
                    slots: link.image.active_funcs.len(),
                    required: link.entry.filter(|_| config.require_entry),
                }
                .compile(config.backend(), cancel)?,
                target_end,
            ))
        };
        let changes = Changes::prepare(
            link.image.active_funcs.len(),
            link.changes.unwrap_or_default(),
            bodies,
            (link.id, link.units, link.slots),
            image,
            cancel,
        )?;
        let queue = if mode == JitMode::Tiered {
            Some(config.worker()?)
        } else if link.base.is_some() || changes.pending_recovery {
            // A required general entry is already callable. Rebinding or
            // recovering its optimized alternative is optional.
            config.worker().ok()
        } else {
            None
        };
        let (tier, pending) = match link.base {
            Some(base) => (base.successor(queue), Some(changes)),
            None => (JitCache::initial(queue, changes, cancel)?, None),
        };
        Ok((CompiledCode::Jit(tier), pending))
    }

    /// The initial eager batch can name all its ordinary callees. Only
    /// callees with a consumer need a second, unframed entry for rebinding.
    /// A retained loop can still need the unchanged half of a pair of
    /// callees. Later batches can also serve callers outside their input.
    pub(super) fn initial_leaves(
        &self,
        projected: &[Option<JitBody>],
        slots: &WireSlots,
        interfaces: &InterfaceTables,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<bool>>, LinkError> {
        if projected.is_empty()
            || !matches!(self, Self::Jit(config) if config.mode() == Some(JitMode::Eager))
        {
            return Ok(None);
        }
        let mut needed = Vec::new();
        needed
            .try_reserve_exact(slots.len())
            .map_err(|_| LinkError::Allocation("initial leaf slots"))?;
        needed.resize(slots.len(), false);
        interfaces.mark_leaves(&mut needed, cancel)?;
        for body in projected.iter().flatten() {
            poll(cancel)?;
            for block in &body.blocks {
                poll(cancel)?;
                for op in &block.instructions {
                    poll(cancel)?;
                    if let JitInstruction::Direct(site) = op
                        && let Some(slot) = slots[site.target]
                    {
                        needed[slot.index()] = true;
                    }
                }
            }
        }
        Ok(Some(needed))
    }
}

impl NativeDispatch {
    /// Only linked sites identify the installed primitive and the exact
    /// physical constructor representation.
    /// Keep the original call PC and outgoing banks for retained activations.
    pub(super) fn specialize(
        &self,
        projected: &mut [Option<JitBody>],
        units: &[Arc<Unit>],
        slots: &WireSlots,
        uniform: impl Fn(FunctionRef) -> bool,
        layouts: &StorageLayouts,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        if !cfg!(all(target_pointer_width = "64", target_endian = "little")) {
            return Ok(());
        }
        for (wire, body) in projected.iter_mut().enumerate() {
            let Some(body) = body else { continue };
            let prepared = units[wire]
                .body(BodyIndex::new(wire as u32))
                .expect("projected body");
            if let Some(LeafExport::Closure {
                tag, refs, scalars, ..
            }) = &mut body.export_leaf
            {
                // This signature belongs to this image only. Exhaustion
                // leaves the generated entry available through Runtime.
                debug_assert_eq!(
                    prepared.closure_captures,
                    Some([usize::from(*refs), usize::from(*scalars)])
                );
                *tag = prepared.closure_tag();
                if *tag == 0 {
                    body.export_leaf = None;
                }
            } else {
                body.export_leaf = slots
                    .get(wire)
                    .copied()
                    .flatten()
                    .filter(|slot| uniform(*slot))
                    .map(|slot| LeafExport::Slot(slot.index() as u32));
            }
            body.ssa.literal_owner = prepared.literal_owner();
            let mut may_guard = false;
            let mut lengths = Extents::new(&body.ssa, body.ref_count);
            // A private child can return without visiting Runtime. Match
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
                let end = block.instructions.len();
                for (offset, op) in block.instructions.iter_mut().rev().enumerate() {
                    poll(cancel)?;
                    match *op {
                        JitInstruction::Literal {
                            pc, ref mut source, ..
                        } => {
                            *source = prepared.literal_source(prepared.instruction(pc).index());
                        }
                        JitInstruction::StaticRoot {
                            pc, ref mut slot, ..
                        } => {
                            // Only the supplier knows the stable actor slot.
                            *slot = Some(prepared.instruction(pc).index());
                        }
                        JitInstruction::Construct(site) => {
                            if let Some(plan) = allocation(units, prepared, site) {
                                *op = JitInstruction::Allocate(Box::new(plan));
                            }
                        }
                        // Only ordinary direct calls select the adopted slot.
                        // Even a zero-capture closure has a defining image.
                        JitInstruction::Direct(ref mut site) if site.captures.is_none() => {
                            site.slot = slots.get(site.target).copied().flatten();
                        }
                        JitInstruction::Dispatch(ref mut group) => {
                            for site in &mut group.arms {
                                if let Some(inputs) = &mut site.captures {
                                    inputs.dispatch_tag = units[site.target]
                                        .body(BodyIndex::new(site.target as u32))
                                        .expect("closure arm")
                                        .closure_tag();
                                }
                            }
                        }
                        // The interface receiver selects the Native at run time.
                        JitInstruction::Call(CallSite {
                            target: CallTarget::Interface { .. },
                            ..
                        }) => {
                            may_guard = true;
                        }
                        // Installed operations retain the original call poll.
                        JitInstruction::Call(
                            site @ CallSite {
                                pc,
                                target: CallTarget::Native(_),
                                args,
                                result,
                                ..
                            },
                        ) => {
                            // Linking remaps the module import to its installed slot.
                            let pc = pc as usize;
                            let slot = prepared.instruction(pc).extension().function_target();
                            let linked = self.get(slot);
                            may_guard |= matches!(linked.invoker, NativeInvoker::Guard(_));
                            if offset == 0
                                && let ScalarTerminator::Trap { pc: trap_pc } = block.terminator
                                && matches!(linked.invoker, NativeInvoker::Failure(_))
                                && matches!(linked.result, PreparedNativeResult::Never)
                            {
                                failure = Some(ScalarTerminator::NativeFailure { pc, trap_pc });
                            } else {
                                lengths.record(index, end - offset, site, &linked.invoker);
                                if let Some(kind) = linked.primitive(
                                    slot,
                                    site,
                                    &mut leaves,
                                    prepared,
                                    &body.ssa,
                                    layouts,
                                ) {
                                    *op = JitInstruction::Primitive {
                                        pc,
                                        kind,
                                        args,
                                        result,
                                    };
                                }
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
            lengths.apply(&mut body.blocks, cancel)?;
            body.ssa.may_guard = may_guard;
        }
        Ok(())
    }
}

impl PreparedNativeCall {
    fn primitive(
        &self,
        slot: u32,
        site: CallSite,
        leaves: &mut usize,
        prepared: &PreparedFunc,
        ssa: &NativeSsa,
        layouts: &StorageLayouts,
    ) -> Option<InstalledOp> {
        let CallSite { args, result, .. } = site;
        if let JitSlot::Scalar(_) = result {
            return self.invoker.scalar_op();
        }
        if result == JitSlot::Empty
            && matches!(self.result, PreparedNativeResult::Unit)
            && let Some(kind) = self.invoker.range_move()
        {
            return Some(kind);
        }
        // Never fall through to a fixed-width constructor or reference access.
        if let NativeInvoker::Buffer(buffer) = &self.invoker
            && buffer.storage.physical() == ArrayKind::Product
            && !buffer.is_move()
        {
            let (instruction, action) = prepared.native_site(prepared.exec_pc(site.pc as usize));
            return product::bind(
                self,
                *buffer,
                site,
                [instruction.a(), instruction.b()],
                action?,
                ssa,
                layouts,
            );
        }
        let direct = matches!(
            self.result,
            PreparedNativeResult::Ref {
                encoding: PreparedRefResult::Direct(_),
                vtable: None
            }
        );
        Some(match (&self.invoker, result) {
            (NativeInvoker::IntegerPair(contract), result) => {
                let group = matches!(result, JitSlot::Group(ScalarGroup::Two(_), None));
                let some = match &self.result {
                    PreparedNativeResult::Ref {
                        encoding: PreparedRefResult::Option(layout, _),
                        vtable: None,
                    } if group
                        || (matches!(result, JitSlot::Root(_))
                            && usize::BITS == 64
                            && layout.storage == EnumStorage::Scalar) =>
                    {
                        Some(layout.some)
                    }
                    _ if direct && group => None,
                    _ => return None,
                };
                InstalledOp::IntegerPair {
                    contract: *contract,
                    some,
                }
            }
            (NativeInvoker::StringSlice(_), JitSlot::Root(_)) if direct => InstalledOp::StringSlice,
            (NativeInvoker::Buffer(buffer), JitSlot::Root(_))
                if direct && buffer.operation == BufferMethod::New =>
            {
                InstalledOp::NewBuffer(buffer.storage.physical())
            }
            (NativeInvoker::StringCompare, JitSlot::Root(_)) => {
                let layout = self.result.ordering_leaf()?;
                let word = |order| {
                    let (tag, bits) = layout.immediate(order);
                    GcSlot::inline_word(tag, bits)
                };
                InstalledOp::StringCompare([
                    word(Ordering::Less)?,
                    word(Ordering::Equal)?,
                    word(Ordering::Greater)?,
                ])
            }
            (NativeInvoker::Array(array), JitSlot::Empty)
                if array.is_move() && matches!(self.result, PreparedNativeResult::Unit) =>
            {
                InstalledOp::UnitLeaf(slot)
            }
            (NativeInvoker::Guard(operation), JitSlot::Empty)
                if matches!(self.result, PreparedNativeResult::Unit) =>
            {
                match operation {
                    GuardOperation::Leave => *leaves += 1,
                    GuardOperation::Probe | GuardOperation::Exclusive => {
                        *leaves = leaves.checked_sub(1)?;
                    }
                }
                InstalledOp::UnitLeaf(slot)
            }
            (NativeInvoker::Buffer(buffer), result) => {
                match (buffer.operation, buffer.storage.logical(), result) {
                    (_, _, JitSlot::Empty)
                        if buffer.is_move()
                            && matches!(self.result, PreparedNativeResult::Unit) =>
                    {
                        InstalledOp::UnitLeaf(slot)
                    }
                    (BufferMethod::Read | BufferMethod::Write, _, _)
                        if buffer.storage.physical() == ArrayKind::Wide =>
                    {
                        return match (buffer.operation, result, args.roots, args.scalars.count) {
                            (
                                BufferMethod::Read,
                                JitSlot::Group(ScalarGroup::Two(_), None),
                                1,
                                1,
                            ) => Some(InstalledOp::Read(ArrayKind::Wide)),
                            (BufferMethod::Write, JitSlot::Empty, 1, 3) => {
                                Some(InstalledOp::Write(ArrayKind::Wide))
                            }
                            _ => None,
                        };
                    }
                    (BufferMethod::Read, ArrayKind::Ref, JitSlot::Root(_)) => {
                        match buffer.storage.packed() {
                            Some(layout) => InstalledOp::ReadPacked(layout),
                            None => InstalledOp::Read(ArrayKind::Ref),
                        }
                    }
                    (_, ArrayKind::Unit | ArrayKind::Never, _) => return None,
                    (BufferMethod::Write, element, JitSlot::Empty) => match buffer.storage.packed()
                    {
                        Some(layout) => InstalledOp::WritePacked(layout),
                        None => InstalledOp::Write(element),
                    },
                    _ => return None,
                }
            }
            _ => return None,
        })
    }
}

fn allocation(units: &[Arc<Unit>], body: &PreparedFunc, site: Constructor) -> Option<Allocation> {
    let roots = usize::from(site.args.roots);
    let scalars = usize::from(site.args.scalars.count);
    // native_layout requires a real page class for the entire tail.
    // Its capacity also bounds unrolled stores on this primary path.
    // The region planner separately charges duplicated input words.
    let tail = match site.kind {
        ConstructorKind::Struct => NativeTail::Struct,
        ConstructorKind::Variant(tag) => NativeTail::Variant(tag),
        ConstructorKind::GroupArray { count } => {
            let inst = body.instruction(site.pc as usize);
            if body.array_storage(inst.a()).physical() != ArrayKind::Wide
                || usize::from(count) * 2 != scalars
            {
                return None;
            }
            NativeTail::WideArray
        }
        ConstructorKind::RefArray => {
            // The reservation and initializer below require a full word for
            // every edge. A packed tail needs the original constructor. Its
            // Compact destination is a local, whereas site.dst is an SSA ID.
            let dst = body.instruction(site.pc as usize).a();
            if body.array_storage(dst).physical() != ArrayKind::Ref {
                return None;
            }
            NativeTail::RefArray
        }
        // The verifier distinguished generated entries from named values.
        // Only a generated entry has a capture layout (even when empty)
        // and an exact address. Named values need ordinary selection.
        // The allocation guard retains any required Host walk.
        ConstructorKind::Closure(wire) => {
            let target = units.get(wire.index())?.body(BodyIndex::from_wire(wire))?;
            let captures = target.closure_captures?;
            debug_assert_eq!(captures, [roots, scalars]);
            NativeTail::Closure(target.native_index()?, target.closure_tag())
        }
        ConstructorKind::MappedStruct
        | ConstructorKind::Future
        | ConstructorKind::Named
        | ConstructorKind::ScalarArray
        | ConstructorKind::Tuple => {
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
