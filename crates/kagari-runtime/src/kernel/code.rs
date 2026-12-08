//! Private linking of verified KBC2 bodies into immutable execution images.

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

#[cfg(test)]
use std::sync::Weak;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_bytecode::{
    compact::{
        program::{
            CompactFunction, CompactModule, CompactProgram, DebugLocal, Origin, PcOrigin, SlotType,
            TypedConstant,
        },
        verify::{
            ClosureEntry, ParkKind, ParkLiveness, SelfTailCall, VerifiedCompactParts,
            VerifiedCompactProgram, VerifyError,
        },
        word::{
            CompactOp, DecodedInstruction, Opcode, Operands,
            read::{Extension, InstructionWords, Lanes},
        },
    },
    instruction::ConstantOperand,
};
use kagari_exec::{
    decode_limits::MAX_FUNCTIONS, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
    source::manifest::SourceDocumentAnchor, statics::StaticDescriptor,
    updates::limits::UpdateError,
};
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty};
use thiserror::Error;

use self::{
    aggregate::{AggregateContracts, AggregateSite, ModuleAggregates},
    control::PreparedSwitch,
    host::{BodyHostFields, HostFields, HostInstallation, ModuleHostFields},
    interfaces::{
        InterfaceCall, InterfaceMethod, InterfaceModule, InterfaceSlots, InterfaceTables,
    },
    reload::{ReloadFacts, ReloadPlan},
    statics::{StaticReloadEvidence, StaticSlots},
};
use super::{
    heap::{
        GcError, GcSlot,
        strings::{Literal, StringLiteralPool},
    },
    host::{BoundHostField, HostBindings, HostFault},
};

pub(super) mod aggregate;
mod control;
mod host;
mod interfaces;
mod reload;
mod statics;

#[cfg(test)]
pub(super) mod tests;

static NEXT_IMAGE_ID: AtomicU64 = AtomicU64::new(1);

type FunctionSlots = HashMap<ConcreteFunctionIdentity, FunctionRef>;
type Constants = Arc<[LinkedConstant]>;

#[derive(Debug)]
enum LinkedConstant {
    Scalar(u64),
    String(Literal),
}

#[derive(Debug, Error, PartialEq, Eq)]
pub(super) enum LinkError {
    #[error("compact linking cancelled")]
    Cancelled,

    #[error("compact candidate verification failed: {0}")]
    CandidateVerification(VerifyError),

    #[error("cannot establish compact declaration correspondence: {0}")]
    ReloadIdentity(DefinitionReferenceError),

    #[error("reload removed module {0}")]
    MissingModule(ModuleIdentity),

    #[error("reload removed or changed declaration {0:?}")]
    IncompatibleDeclaration(DefinitionId),

    #[error("compact reload cannot establish the indexed body of ambiguous local {0:?}")]
    AmbiguousLocal(DefinitionId),

    #[error("reload removed or changed public declarations of module {0}")]
    IncompatiblePublicContract(ModuleIdentity),

    #[error("reload did not preserve a public namespace, path contract, or entry")]
    IncompatibleExports,

    #[error("compact public namespace comparison limit exceeded")]
    ExportComparisonLimit,

    #[error("compact image identity or epoch space exhausted")]
    IdentityExhausted,

    #[error("reload root module does not match the base image")]
    DifferentRoot,

    #[error("reload removed the implementation for stable function slot {slot:?}")]
    MissingFunction { slot: FunctionRef },

    #[error("reload changed the signature of stable function slot {slot:?}")]
    IncompatibleSignature { slot: FunctionRef },

    #[error("reload removed or changed aggregate layout for {0:?}")]
    IncompatibleAggregateLayout(DefinitionId),

    #[error("reload removed or changed static contract for {0:?}")]
    IncompatibleStatic(DefinitionId),

    #[error("compact lineage function slot limit exceeded")]
    FunctionSlotLimit,

    #[error("compact static slot limit exceeded")]
    StaticSlotLimit,

    #[error("cannot compare static initializer recipes: {0}")]
    InitializerEvidence(UpdateError),

    #[error("unable to link UTF-8 literal: {0}")]
    Literal(#[from] GcError),

    #[error("reload removed or changed the interface application at stable slot {slot}")]
    IncompatibleInterface { slot: u32 },

    #[error("compact lineage interface slot limit exceeded")]
    InterfaceSlotLimit,

    #[error("cannot link Host schema {declaration:?}: {source}")]
    HostSchema {
        declaration: DefinitionId,
        source: HostFault,
    },

    #[error("cannot link Host field {field:?}: {source}")]
    HostField {
        field: DefinitionId,
        source: HostFault,
    },

    #[error("compact kernel does not support {opcode} in body {function:?} at word PC {pc}")]
    UnsupportedOpcode {
        function: FunctionRef,
        pc: usize,
        opcode: Opcode,
    },
}

impl From<DefinitionReferenceError> for LinkError {
    fn from(error: DefinitionReferenceError) -> Self {
        match error {
            DefinitionReferenceError::Cancelled => Self::Cancelled,
            error => Self::ReloadIdentity(error),
        }
    }
}

/// A checked named binding holds a lineage-stable slot, not a raw authored
/// occurrence (which might identify a different implementation next epoch).
pub(super) struct NamedEntry {
    lineage_id: u64,
    slot: FunctionRef,
    introduced_in: u64,
}

/// Dense address in one exact epoch. Only that epoch's lease resolves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BodyIndex(u32);

impl BodyIndex {
    /// Construct an exact address from a prepared `MakeFuture` target. Resolve
    /// it in the lease containing that instruction, never in active dispatch.
    pub(super) fn new(raw: u32) -> Self {
        Self(raw)
    }

    fn from_wire(wire: FunctionRef) -> Self {
        Self::new(wire.index() as u32)
    }
}

/// The linker tags exact-epoch targets in its private copy of the 24-bit
/// operand. Wire bytecode never uses this tag or addresses stable slots.
const EXACT_BODY: u32 = 1 << 23;
const _: () = assert!(MAX_FUNCTIONS <= EXACT_BODY as usize);

#[derive(Clone, Copy)]
pub(super) enum ClosureTarget {
    Named(FunctionRef),
    Exact(BodyIndex),
}

impl ClosureTarget {
    pub(super) fn decode(operand: u32) -> Self {
        if operand & EXACT_BODY == 0 {
            Self::Named(FunctionRef::new(operand as usize))
        } else {
            Self::Exact(BodyIndex(operand & !EXACT_BODY))
        }
    }

    fn encode(self) -> u32 {
        match self {
            Self::Named(slot) => slot.index() as u32,
            Self::Exact(body) => EXACT_BODY | body.0,
        }
    }
}

#[derive(Debug)]
pub(super) struct CodeLease {
    image_id: u64,
    lineage_id: u64,
    epoch: u64,
    bodies: Box<[PreparedFunc]>,
    documents: Box<[SourceDocumentAnchor]>,
}

impl CodeLease {
    pub(super) fn image_id(&self) -> u64 {
        self.image_id
    }

    pub(super) fn lineage_id(&self) -> u64 {
        self.lineage_id
    }

    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }

    pub(super) fn body(&self, index: BodyIndex) -> Option<&PreparedFunc> {
        self.bodies.get(index.0 as usize)
    }

    pub(super) fn source_document(&self, file: u32) -> Option<&SourceDocumentAnchor> {
        self.documents.get(file as usize)
    }
}

#[derive(Debug)]
struct ActiveSlot {
    body: BodyIndex,
    // A sibling draft may reuse this slot, but never this introduction ID.
    introduced_in: u64,
}

type StaticBinding = StaticDescriptor<BodyIndex>;

/// Current dispatch and storage view. Literal leases outlive individual code
/// epochs because a heap edge can contain a literal without owning its code.
#[derive(Debug)]
pub(super) struct ProgramImage {
    pub(super) code: Arc<CodeLease>,
    literals: StringLiteralPool,
    // A successful link must fill every inherited named slot; only staging has holes.
    active_funcs: Box<[ActiveSlot]>,
    interfaces: InterfaceTables,
    statics: Box<[StaticBinding]>,
    host: HostInstallation,
    entry: Option<FunctionRef>,
}

impl ProgramImage {
    pub(super) fn image_id(&self) -> u64 {
        self.code.image_id()
    }

    pub(super) fn epoch(&self) -> u64 {
        self.code.epoch()
    }

    fn bind_named(&self, slot: FunctionRef) -> Option<NamedEntry> {
        let active = self.active_funcs.get(slot.index())?;
        Some(NamedEntry {
            lineage_id: self.code.lineage_id(),
            slot,
            introduced_in: active.introduced_in,
        })
    }

    /// Only compatible signatures can inherit a slot. The introduction proof
    /// additionally rejects a binding made against a sibling candidate.
    pub(super) fn resolve_named(&self, entry: &NamedEntry) -> Option<FunctionRef> {
        let active = self.active_funcs.get(entry.slot.index())?;
        (entry.lineage_id == self.code.lineage_id() && entry.introduced_in == active.introduced_in)
            .then_some(entry.slot)
    }

    pub(super) fn body_index(&self, slot: FunctionRef) -> Option<BodyIndex> {
        Some(self.active_funcs.get(slot.index())?.body)
    }

    pub(super) fn function(&self, slot: FunctionRef) -> Option<&PreparedFunc> {
        self.code.body(self.body_index(slot)?)
    }

    pub(super) fn interface_method(
        &self,
        application: u32,
        call: &InterfaceCall,
    ) -> Option<&InterfaceMethod> {
        self.interfaces.method(application, call)
    }

    pub(super) fn static_bindings(&self) -> &[StaticBinding] {
        &self.statics
    }

    /// Installation to use when creating the actor-local Host store. A reload
    /// preserves this installation, so existing actors keep their stores.
    pub(super) fn host_bindings(&self) -> Option<&HostBindings> {
        self.host.bindings()
    }

    #[cfg(test)]
    pub(super) fn named_slot_count(&self) -> usize {
        self.active_funcs.len()
    }

    pub(super) fn entry(&self) -> Option<FunctionRef> {
        self.entry
    }
}

/// Cold publication state. Neither actors nor exact code leases own it.
///
/// This kernel admits module/declaration/export correspondence, named signature
/// continuity, aggregate layouts, static contracts and lexical recipes, and
/// verified script interface tables. Generated async resumes are exact bodies,
/// and scalar Host fields keep their installed adapters across reloads. This is
/// not a complete retained-demand proof for general Native or Host dispatch.
/// Before that admission, the coordinator must retain the
/// `kagari_exec::updates::DemandEnvelope` and stage the retained-demand proof
/// against candidate coverage, as the legacy `RetainedDemands` owner does.
/// Code leases are not that history.
#[derive(Debug)]
pub(super) struct LineageReloadState {
    root: ModuleIdentity,
    facts: ReloadFacts,
    slots: FunctionSlots,
    aggregates: AggregateContracts,
    static_slots: StaticSlots,
    static_evidence: StaticReloadEvidence,
    interface_slots: InterfaceSlots,
}

/// An independently linked installation or a candidate against one exact base.
/// Publication consumes it and commits both halves under the same lock.
#[derive(Debug, Clone)]
pub(super) struct StagedProgram {
    base_image_id: Option<u64>,
    static_prefix: usize,
    pub(super) image: Arc<ProgramImage>,
    reload: Arc<LineageReloadState>,
}

impl StagedProgram {
    pub(super) fn link(
        product: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        Self::link_against(product, None, HostInstallation::default(), cancel)
    }

    /// Link against an immutable Host installation shared by this lineage's actors.
    pub(super) fn link_with_bindings(
        product: VerifiedCompactProgram,
        bindings: Arc<HostBindings>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        Self::link_against(product, None, HostInstallation::new(bindings), cancel)
    }

    pub(super) fn prepare_successor(
        &self,
        cancel: &CancellationToken,
        prepare: impl FnOnce(&ProgramImage) -> Result<CompactProgram, LinkError>,
    ) -> Result<Self, LinkError> {
        poll(cancel)?;
        let draft = prepare(&self.image)?;
        let verified = VerifiedCompactProgram::new(draft, cancel).map_err(|error| match error {
            VerifyError::Cancelled => LinkError::Cancelled,
            error => LinkError::CandidateVerification(error),
        })?;
        Self::link_against(verified, Some(self), self.image.host.clone(), cancel)
    }

    fn link_against(
        product: VerifiedCompactProgram,
        previous: Option<&Self>,
        host: HostInstallation,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        poll(cancel)?;
        let VerifiedCompactParts {
            mut program,
            decoded,
            owners,
            vtable_abis,
            closures,
            park_liveness,
            self_tail_calls,
            ..
        } = product.into_parts();
        let root = program.modules[program.root.index()].identity.clone();
        if previous.is_some_and(|base| base.reload.root != root) {
            return Err(LinkError::DifferentRoot);
        }
        let epoch = match previous {
            Some(base) => base
                .image
                .epoch()
                .checked_add(1)
                .ok_or(LinkError::IdentityExhausted)?,
            None => 0,
        };
        let facts = ReloadFacts::capture(&program, cancel)?;
        let static_evidence = StaticReloadEvidence::take(&mut program.update_evidence, cancel)?;
        let plan = previous
            .map(|base| ReloadPlan::new(base, &facts, &program, &static_evidence, cancel))
            .transpose()?;
        if let Some((base, plan)) = previous.zip(plan.as_ref()) {
            plan.check(&base.reload.facts, &facts, &root, cancel)?;
        }
        let slots = SlotPlan::new(&program, previous, plan.as_ref(), cancel)?;
        let (static_slots, statics) = StaticSlots::link(&program, previous, plan.as_ref(), cancel)?;
        if let Some((base, plan)) = previous.zip(plan.as_ref()) {
            static_evidence.check_reload(&base.reload.static_evidence, plan, cancel)?;
        }
        let (interface_slots, interfaces, interface_modules) = InterfaceTables::link(
            &program.modules,
            &program.functions,
            &vtable_abis,
            previous,
            plan.as_ref(),
            &slots,
            cancel,
        )?;
        let mut aggregates = AggregateContracts::default();
        let mut literals = previous
            .map(|base| base.image.literals.clone())
            .unwrap_or_default();
        let mut modules = link_modules(
            &program.modules,
            &mut aggregates,
            &mut literals,
            &host,
            cancel,
        )?;
        if let Some((base, plan)) = previous.zip(plan.as_ref()) {
            aggregates.check_reload(&base.reload.aggregates, plan, cancel)?;
        }
        let mut bodies = Vec::with_capacity(program.functions.len());
        for (i, ((body, owner), parks)) in program
            .functions
            .into_iter()
            .zip(owners)
            .zip(park_liveness)
            .enumerate()
        {
            poll(cancel)?;
            let owner = owner.index();
            bodies.push(PreparedFunc::link(
                body,
                BodyFacts {
                    wire: FunctionRef::new(i),
                    decoded: &decoded[i],
                    closure: closures[i].as_ref(),
                    parks: parks.expect("verified body has park liveness"),
                    tail_calls: &self_tail_calls[i],
                },
                BodyLink {
                    slots: &slots,
                    statics: &static_slots,
                    module: &program.modules[owner],
                    linked: &mut modules[owner],
                    interfaces: &interface_modules[owner],
                },
                cancel,
            )?);
        }
        let entry = program.exports.entry.map(|declaration| {
            slots.by_identity[&ConcreteFunctionIdentity {
                declaration,
                arguments: Vec::new(),
                generated: None,
            }]
        });
        let documents = program
            .source_manifest
            .map_or_else(Box::default, |manifest| {
                manifest.documents.into_boxed_slice()
            });
        poll(cancel)?;
        let image_id = NEXT_IMAGE_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| LinkError::IdentityExhausted)?;
        let active_funcs = slots.active_slots(previous, image_id, cancel)?;
        Ok(Self {
            base_image_id: previous.map(|base| base.image.image_id()),
            static_prefix: previous.map_or(0, |base| base.image.static_bindings().len()),
            image: Arc::new(ProgramImage {
                code: Arc::new(CodeLease {
                    image_id,
                    lineage_id: previous.map_or(image_id, |base| base.image.code.lineage_id()),
                    epoch,
                    bodies: bodies.into_boxed_slice(),
                    documents,
                }),
                literals,
                active_funcs,
                interfaces,
                statics,
                host,
                entry,
            }),
            reload: Arc::new(LineageReloadState {
                root,
                facts,
                slots: slots.by_identity,
                aggregates,
                static_slots,
                static_evidence,
                interface_slots,
            }),
        })
    }

    #[cfg(test)]
    pub(super) fn reload_watch(&self) -> Weak<LineageReloadState> {
        Arc::downgrade(&self.reload)
    }

    pub(super) fn base_image_id(&self) -> Option<u64> {
        self.base_image_id
    }

    pub(super) fn introduced_statics(&self) -> (usize, &[StaticBinding]) {
        (
            self.static_prefix,
            &self.image.static_bindings()[self.static_prefix..],
        )
    }

    pub(super) fn function_ref(&self, identity: &ConcreteFunctionIdentity) -> Option<FunctionRef> {
        self.reload.slots.get(identity).copied()
    }

    pub(super) fn bind_named(&self, identity: &ConcreteFunctionIdentity) -> Option<NamedEntry> {
        self.image.bind_named(self.function_ref(identity)?)
    }
}

struct SlotPlan {
    by_identity: FunctionSlots,
    wire_to_stable: Vec<Option<FunctionRef>>,
    stable_to_body: Vec<Option<BodyIndex>>,
}

impl SlotPlan {
    fn new(
        program: &CompactProgram,
        previous: Option<&StagedProgram>,
        plan: Option<&ReloadPlan>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let count = program.functions.len();
        let mut by_identity = HashMap::with_capacity(count);
        let mut wire_to_stable = vec![None; count];
        let mut stable_to_body =
            vec![None; previous.map_or(0, |base| base.image.active_funcs.len())];
        let mut stable_slots = HashMap::with_capacity(stable_to_body.len());
        if let Some((base, plan)) = previous.zip(plan) {
            for (identity, &slot) in &base.reload.slots {
                poll(cancel)?;
                let key = plan.previous.normalize(identity, cancel)?;
                if stable_slots.insert(key, Some(slot)).is_some() {
                    return Err(DefinitionReferenceError::InvalidContract.into());
                }
            }
        }
        for (wire, body) in program.functions.iter().enumerate() {
            poll(cancel)?;
            if body.identity.named_declaration().is_none() {
                continue;
            }
            let linked_body = Some(BodyIndex::new(wire as u32));
            let inherited = if let Some(plan) = plan {
                let key = plan.candidate.normalize(&body.identity, cancel)?;
                match stable_slots.entry(key) {
                    Entry::Vacant(entry) => {
                        entry.insert(None);
                        None
                    }
                    Entry::Occupied(mut entry) => Some(
                        entry
                            .get_mut()
                            .take()
                            .ok_or(DefinitionReferenceError::InvalidContract)?,
                    ),
                }
            } else {
                None
            };
            let slot = if let Some(slot) = inherited {
                let (base, plan) = previous.zip(plan).expect("comparison base");
                let old = base.image.function(slot).expect("inherited named slot");
                if !plan.equivalent(&old.signature, &body.signature, cancel)? {
                    return Err(LinkError::IncompatibleSignature { slot });
                }
                stable_to_body[slot.index()] = linked_body;
                slot
            } else {
                if stable_to_body.len() == MAX_FUNCTIONS {
                    return Err(LinkError::FunctionSlotLimit);
                }
                let slot = FunctionRef::new(stable_to_body.len());
                stable_to_body.push(linked_body);
                slot
            };
            by_identity.insert(body.identity.clone(), slot);
            wire_to_stable[wire] = Some(slot);
        }
        Ok(Self {
            by_identity,
            wire_to_stable,
            stable_to_body,
        })
    }

    fn active_slots(
        &self,
        previous: Option<&StagedProgram>,
        image_id: u64,
        cancel: &CancellationToken,
    ) -> Result<Box<[ActiveSlot]>, LinkError> {
        self.stable_to_body
            .iter()
            .enumerate()
            .map(|(slot, body)| {
                poll(cancel)?;
                Ok(ActiveSlot {
                    body: body.ok_or_else(|| LinkError::MissingFunction {
                        slot: FunctionRef::new(slot),
                    })?,
                    introduced_in: previous
                        .and_then(|base| base.image.active_funcs.get(slot))
                        .map_or(image_id, |active| active.introduced_in),
                })
            })
            .collect()
    }

    fn target(&self, wire: FunctionRef) -> ClosureTarget {
        self.wire_to_stable[wire.index()].map_or_else(
            || ClosureTarget::Exact(BodyIndex::from_wire(wire)),
            ClosureTarget::Named,
        )
    }
}

struct BodyFacts<'a> {
    wire: FunctionRef,
    decoded: &'a [DecodedInstruction],
    closure: Option<&'a ClosureEntry>,
    parks: Box<[ParkLiveness]>,
    tail_calls: &'a [SelfTailCall],
}

struct BodyLink<'a, 'module> {
    slots: &'a SlotPlan,
    statics: &'a StaticSlots,
    module: &'a CompactModule,
    linked: &'a mut LinkModule<'module>,
    interfaces: &'a InterfaceModule<'a>,
}

/// Per-image physical frame contract and linked executable body.
#[derive(Debug)]
pub(super) struct PreparedFunc {
    pub(super) total_refs: usize,
    pub(super) total_scalars: usize,
    pub(super) max_out_refs: usize,
    pub(super) max_out_scalars: usize,
    pub(super) ref_param_count: usize,
    pub(super) scalar_param_count: usize,
    /// Hidden ref/scalar prefixes, separate from the user signature. `Some`
    /// also distinguishes zero-capture generated bodies from named values.
    pub(super) closure_captures: Option<[usize; 2]>,
    pub(super) signature: Signature,
    pub(super) identity: Arc<ConcreteFunctionIdentity>,
    pub(super) entry_pc: u32,
    pub(super) is_async: bool,
    // Same word spans as the verified body. Prepared operands can address
    // stable slots or exact data in this lease instead of their wire tables.
    words: Box<[CompactOp]>,
    aggregate_sites: Box<[AggregateSite]>,
    closure_types: Box<[Option<Ty>]>,
    interface_calls: Box<[InterfaceCall]>,
    switches: Box<[PreparedSwitch]>,
    tail_calls: Box<[u32]>,
    constants: Constants,
    origins: Box<[PcOrigin]>,
    debug_locals: Box<[DebugLocal]>,
    parks: Box<[ParkLiveness]>,
    host_fields: HostFields,
}

impl PreparedFunc {
    fn link(
        mut body: CompactFunction,
        facts: BodyFacts<'_>,
        link: BodyLink<'_, '_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let wire = facts.wire;
        let closure = facts.closure;
        let entry_pc = closure.map_or(0, |entry| entry.entry_pc());
        let mut aggregate_sites = Vec::new();
        let mut closure_types = Vec::new();
        let mut interface_calls = Vec::new();
        let mut interface_call_indices = HashMap::new();
        let mut host_fields = BodyHostFields::default();
        for instruction in facts.decoded {
            poll(cancel)?;
            if instruction.start_pc < entry_pc {
                // The verifier treats CaptureRef/Scalar as a prefix declaration,
                // not executable code. The VM binds it at frame admission.
                continue;
            }
            if !supported(instruction.opcode) {
                return Err(LinkError::UnsupportedOpcode {
                    function: wire,
                    pc: instruction.start_pc,
                    opcode: instruction.opcode,
                });
            }
            // A relocated field is always in the last word, including ABx
            // static accesses whose optional Wide precedes the primary.
            let last = &mut body.words[instruction.next_pc - 1];
            match instruction.operands {
                Operands::CallDirect { target, .. } => {
                    let target = link.slots.wire_to_stable[target as usize]
                        .expect("verified named direct target");
                    *last = Extension(*last)
                        .replace_function_target(target.index() as u32)
                        .ok_or(LinkError::FunctionSlotLimit)?;
                }
                Operands::MakeFuture { target, .. } => {
                    // This opcode always names an exact body. Dense body order
                    // currently matches wire order; no named-slot lookup applies.
                    let target = BodyIndex::new(target);
                    *last = Extension(*last)
                        .replace_function_target(target.0)
                        .ok_or(LinkError::FunctionSlotLimit)?;
                }
                Operands::MakeClosure { target, .. } => {
                    let target = link
                        .slots
                        .target(FunctionRef::new(target as usize))
                        .encode();
                    *last = Extension(*last)
                        .replace_function_target(target)
                        .ok_or(LinkError::FunctionSlotLimit)?;
                }
                Operands::Index { index, .. }
                    if matches!(
                        instruction.opcode,
                        Opcode::LoadStaticScalar
                            | Opcode::LoadStaticRef
                            | Opcode::StoreStaticScalar
                            | Opcode::StoreStaticRef
                    ) =>
                {
                    let descriptor = &link.module.statics[index as usize];
                    // Each installed supplier static has its own verified
                    // initializer body. No inherited slot can be left vacant.
                    let slot = link.statics.slot(&descriptor.contract.declaration);
                    *last = Lanes::replace_bx(*last, slot);
                }
                Operands::CallClosure { receiver, .. } => {
                    if closure_types.is_empty() {
                        closure_types.resize(body.refs.len(), None);
                    }
                    let SlotType::Value(ty) = &body.refs[receiver as usize] else {
                        unreachable!("verified closure receiver");
                    };
                    closure_types[receiver as usize] = Some(ty.clone());
                }
                Operands::MakeInterface { table, .. } => {
                    *last = CompactOp(link.interfaces.vtables[table as usize]);
                }
                Operands::CallInterface {
                    receiver, contract, ..
                } => {
                    let linked = if let Some(&linked) = interface_call_indices.get(&contract) {
                        linked
                    } else {
                        let linked = u32::try_from(interface_calls.len())
                            .map_err(|_| LinkError::InterfaceSlotLimit)?;
                        interface_calls.push(link.interfaces.call(
                            &body.interface_calls[contract as usize],
                            &body.refs,
                            receiver,
                            cancel,
                        )?);
                        interface_call_indices.insert(contract, linked);
                        linked
                    };
                    // At most one linked record per distinct 14-bit source ID.
                    *last = Extension(*last)
                        .replace_interface_contract(linked)
                        .ok_or(LinkError::InterfaceSlotLimit)?;
                }
                Operands::Field { field, .. }
                    if matches!(
                        instruction.opcode,
                        Opcode::HostGetFieldScalar | Opcode::HostSetFieldScalar
                    ) =>
                {
                    *last = CompactOp(host_fields.link(field, &mut link.linked.host)?);
                }
                operands => {
                    if let Some(site) = link.linked.aggregates.site(operands) {
                        let index = u32::try_from(aggregate_sites.len())
                            .expect("verified product bounds aggregate sites by its word count");
                        *last = CompactOp(index);
                        aggregate_sites.push(site);
                    }
                }
            }
        }
        let switches = body
            .switches
            .iter()
            .map(|table| PreparedSwitch::link(table, cancel))
            .collect::<Result<_, _>>()?;
        let mut tail_calls = Vec::with_capacity(facts.tail_calls.len());
        for candidate in facts.tail_calls {
            poll(cancel)?;
            tail_calls.push(candidate.call_pc as u32);
        }
        let (ref_param_count, scalar_param_count) = body.param_counts();
        Ok(Self {
            total_refs: body.refs.len(),
            total_scalars: body.scalars.len(),
            max_out_refs: body.max_out_refs.into(),
            max_out_scalars: body.max_out_scalars.into(),
            ref_param_count,
            scalar_param_count,
            closure_captures: closure.map(|entry| {
                let (refs, scalars) = entry.capture_counts();
                [refs, scalars]
            }),
            signature: body.signature,
            identity: Arc::new(body.identity),
            entry_pc: u32::try_from(entry_pc).expect("verified compact entry word PC"),
            is_async: body.is_async,
            words: body.words.into_boxed_slice(),
            aggregate_sites: aggregate_sites.into_boxed_slice(),
            closure_types: closure_types.into_boxed_slice(),
            interface_calls: interface_calls.into_boxed_slice(),
            switches,
            tail_calls: tail_calls.into_boxed_slice(),
            constants: link.linked.constants.clone(),
            origins: body.debug.origins.into_boxed_slice(),
            debug_locals: body.debug.locals.into_boxed_slice(),
            parks: facts.parks,
            host_fields: host_fields.finish(),
        })
    }

    /// Fetch at an already verified logical start, including its `Wide` if present.
    #[inline]
    pub(super) fn instruction(&self, pc: usize) -> InstructionWords {
        InstructionWords::at(&self.words, pc).expect("verified compact instruction framing")
    }

    #[cfg(test)]
    pub(super) fn packed_instructions(&self) -> impl Iterator<Item = InstructionWords> + '_ {
        let mut pc = self.entry_pc as usize;
        std::iter::from_fn(move || {
            if pc == self.words.len() {
                return None;
            }
            let instruction = self.instruction(pc);
            pc = instruction.next_pc;
            Some(instruction)
        })
    }

    /// Metadata for a linked aggregate construction, read, or write.
    pub(super) fn aggregate_site(&self, index: u32) -> AggregateSite {
        self.aggregate_sites[index as usize]
    }

    pub(super) fn closure_type(&self, receiver: u32) -> &Ty {
        self.closure_types[receiver as usize]
            .as_ref()
            .expect("verified closure receiver type")
    }

    pub(super) fn interface_call(&self, contract: u32) -> &InterfaceCall {
        &self.interface_calls[contract as usize]
    }

    pub(super) fn switch_offset(&self, table: u32, selector: u64) -> i64 {
        self.switches[table as usize].offset(selector)
    }

    pub(super) fn is_self_tail_call(&self, pc: u32) -> bool {
        self.tail_calls.binary_search(&pc).is_ok()
    }

    /// Verified liveness for a savepoint, or `None` if no such site is certified.
    /// The PC is the logical instruction start, including any `Wide` prefix.
    pub(super) fn park(&self, pc: u32, kind: ParkKind) -> Option<&ParkLiveness> {
        let index = self
            .parks
            .binary_search_by_key(&(pc, kind), |park| (park.pc, park.kind))
            .ok()?;
        Some(&self.parks[index])
    }

    /// Original watch intervals in this body's unchanged word-PC space.
    pub(super) fn debug_locals(&self) -> &[DebugLocal] {
        &self.debug_locals
    }

    /// Operand of a prepared scalar Host field instruction, not a wire descriptor.
    pub(super) fn host_field(&self, index: u32) -> &BoundHostField {
        self.host_fields.get(index)
    }

    /// Scalar bits in the function's owning module's constant table.
    pub(super) fn constant_bits(&self, index: u32) -> Option<u64> {
        match self.constants.get(index as usize)? {
            LinkedConstant::Scalar(bits) => Some(*bits),
            LinkedConstant::String(_) => None,
        }
    }

    /// The caller keeps the active image's literal leases while this slot is live.
    pub(super) fn literal_slot(&self, index: u32) -> GcSlot {
        let LinkedConstant::String(literal) = &self.constants[index as usize] else {
            unreachable!("verified string literal");
        };
        literal.slot()
    }

    pub(super) fn origin(&self, word_pc: usize) -> Option<&Origin> {
        let index = self
            .origins
            .binary_search_by_key(&word_pc, |entry| entry.pc as usize)
            .ok()?;
        Some(&self.origins[index].origin)
    }
}

fn supported(opcode: Opcode) -> bool {
    matches!(
        opcode,
        Opcode::LoadImmI
            | Opcode::LoadConst
            | Opcode::LoadConstWide
            | Opcode::LoadString
            | Opcode::LoadStringWide
            | Opcode::MakeArrayScalar
            | Opcode::MakeArrayRef
            | Opcode::ArrayRepeatScalar
            | Opcode::ArrayRepeatRef
            | Opcode::ArrayGetScalar
            | Opcode::ArrayGetRef
            | Opcode::ArraySetScalar
            | Opcode::ArraySetRef
            | Opcode::StringPartsJoin
            | Opcode::DisplayString
            | Opcode::StrConcatN
            | Opcode::LoadStaticScalar
            | Opcode::LoadStaticRef
            | Opcode::StoreStaticScalar
            | Opcode::StoreStaticRef
            | Opcode::MakeClosure
            | Opcode::CallClosure
            | Opcode::MakeFuture
            | Opcode::Await
            | Opcode::HostGetFieldScalar
            | Opcode::HostSetFieldScalar
            | Opcode::MakeInterface
            | Opcode::CallInterface
            | Opcode::MakeCellScalar
            | Opcode::MakeCellRef
            | Opcode::ReadCellScalar
            | Opcode::ReadCellRef
            | Opcode::WriteCellScalar
            | Opcode::WriteCellRef
            | Opcode::MoveRef
            | Opcode::MoveScalar
            | Opcode::MoveToOutRef
            | Opcode::MoveToOutScalar
            | Opcode::AddI32
            | Opcode::SubI32
            | Opcode::MulI32
            | Opcode::AddI64
            | Opcode::SubI64
            | Opcode::EqI32
            | Opcode::LtI32
            | Opcode::LtI64
            | Opcode::AddI32Imm
            | Opcode::SubI32Imm
            | Opcode::MulI32Imm
            | Opcode::Jump
            | Opcode::JumpLong
            | Opcode::JumpBack
            | Opcode::JumpBackLong
            | Opcode::JumpIfTrue
            | Opcode::JumpIfTrueLong
            | Opcode::JumpIfFalse
            | Opcode::JumpIfFalseLong
            | Opcode::JumpIfLtI32
            | Opcode::JumpIfLtI32Imm
            | Opcode::ForLoopI32
            | Opcode::ForLoopI64
            | Opcode::Switch
            | Opcode::CallDirect
            | Opcode::MakeStruct
            | Opcode::MakeEnum
            | Opcode::MakeResultErr
            | Opcode::MakeErrResidual
            | Opcode::ForwardErrOrigin
            | Opcode::GetStructFieldRef
            | Opcode::GetStructFieldScalar
            | Opcode::SetStructFieldRef
            | Opcode::SetStructFieldScalar
            | Opcode::GetEnumPayloadRef
            | Opcode::GetEnumPayloadScalar
            | Opcode::EnumTag
            | Opcode::TestEnumVariant
            | Opcode::ReturnUnit
            | Opcode::ReturnRef
            | Opcode::ReturnScalar
            | Opcode::Poll
            | Opcode::Trap
    )
}

struct LinkModule<'a> {
    constants: Constants,
    aggregates: ModuleAggregates,
    host: ModuleHostFields<'a>,
}

fn link_modules<'a>(
    product_modules: &'a [CompactModule],
    aggregates: &mut AggregateContracts,
    literals: &mut StringLiteralPool,
    host: &'a HostInstallation,
    cancel: &CancellationToken,
) -> Result<Vec<LinkModule<'a>>, LinkError> {
    let mut modules = Vec::with_capacity(product_modules.len());
    for module in product_modules {
        poll(cancel)?;

        let mut constants = Vec::with_capacity(module.constants.len());
        for value in &module.constants {
            poll(cancel)?;
            let constant = match &value.value {
                ConstantOperand::Str(text) => LinkedConstant::String(literals.intern(text)?),
                _ => LinkedConstant::Scalar(scalar_bits(value).expect("verified scalar constant")),
            };
            constants.push(constant);
        }
        modules.push(LinkModule {
            constants: Arc::from(constants),
            aggregates: aggregates.module(module, cancel)?,
            host: ModuleHostFields::new(module, host.bindings(), cancel)?,
        });
    }
    Ok(modules)
}

fn scalar_bits(constant: &TypedConstant) -> Option<u64> {
    match (&constant.value, constant.ty) {
        (ConstantOperand::Unit, BuiltinType::Unit) => Some(0),
        (ConstantOperand::Bool(value), BuiltinType::Bool) => Some(u64::from(*value)),
        (ConstantOperand::Char(value), BuiltinType::Char) => Some(u64::from(u32::from(*value))),
        _ => constant.value.numeric_payload(constant.ty),
    }
}

fn poll(cancel: &CancellationToken) -> Result<(), LinkError> {
    cancel.check().map_err(|_| LinkError::Cancelled)
}
