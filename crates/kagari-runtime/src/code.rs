//! Private linking of verified KBC2 bodies into immutable execution images.

use std::{
    collections::{HashMap, hash_map::Entry},
    iter::repeat_n,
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
    program::ConstantOperand,
    program::{
        CompactFunction, CompactModule, CompactProgram, DebugLocal, Origin, PcOrigin, SlotBank,
        SlotType, TypedConstant,
    },
    verify::{
        ClosureEntry, ParkKind, ParkLiveness, SelfTailCall, VerifiedCompactParts,
        VerifiedCompactProgram, VerifyError,
    },
    word::{
        CompactOp, DecodedInstruction, Opcode, Operands,
        hashing::HashInput,
        numeric::NumericEvaluation,
        read::{Extension, InstructionWords, Lanes, PreparedInstruction},
    },
};
use kagari_exec::{
    decode_limits::MAX_FUNCTIONS,
    exec_types::{ConcreteFunctionIdentity, named::NamedDeclaration},
    ids::FunctionRef,
    jit::JitImage,
    source::manifest::SourceDocumentAnchor,
    statics::StaticDescriptor,
    updates::{DemandEnvelope, limits::UpdateError},
};
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty};
use thiserror::Error;

use self::{
    aggregate::{AggregateContracts, AggregateSite, ModuleAggregates, TupleSites},
    aot::AotAdmissionError,
    compiled::{CodePreparation, CompiledCode},
    control::PreparedSwitch,
    demand::{PublicationDemands, RetainedDemands},
    hashing::HashPlan,
    host::{BodyHostFields, HostFields, HostInstallation, ModuleHostFields},
    interfaces::{
        InterfaceCall, InterfaceLink, InterfaceSlots, InterfaceTables, InterfaceTarget, ViewId,
    },
    native::{AdmittedNatives, NativeAdmission, NativeDispatch, NativeSlots, NativeTargets},
    reload::{ReloadFacts, ReloadPlan},
    statics::{StaticReloadEvidence, StaticSlots},
};
use super::{
    compact::jit::{JitPreparationConfig, JitPreparationError},
    heap::{
        GcError, GcSlot,
        strings::{Literal, StringLiteralPool},
    },
    host::{BoundHostField, HostBindings, HostFault},
    native::binding::{NativeBindings, NativeLinkFault, PreparedNativeCall},
    vm::{
        dispatch,
        dto::schema::DtoSchemas,
        numeric::{float_site, remainder_multiplier},
    },
};

pub(super) mod aggregate;
pub(crate) mod aot;
pub(crate) mod compiled;
mod control;
mod demand;
pub(super) mod hashing;
mod host;
pub(super) mod interfaces;
mod native;
pub(crate) mod reflection;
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

/// A verified product could not be linked to an execution image.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkError {
    #[error("compact linking cancelled")]
    Cancelled,

    #[error("compact candidate verification failed: {0}")]
    CandidateVerification(VerifyError),

    #[error(transparent)]
    Jit(#[from] JitPreparationError),

    #[error("cannot prepare a bytecode-only update for an AOT-required entry")]
    RequiredAotUpdate,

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

    #[error("compact retained-demand coverage failed: {0}")]
    RetainedDemand(UpdateError),

    #[error("unable to link UTF-8 literal: {0}")]
    Literal(#[from] GcError),

    #[error("reload removed or changed the interface application at stable slot {slot}")]
    IncompatibleInterface { slot: u32 },

    #[error("inconsistent erased interface signature at method slot {slot}")]
    InterfaceSignature { slot: u32 },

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

    #[error("cannot link native import {declaration:?}: {source}")]
    NativeImport {
        declaration: DefinitionId,
        source: NativeLinkFault,
    },

    #[error("cannot link native storage {0:?}: its declaration differs from the installation")]
    NativeStorage(DefinitionId),

    #[error("cannot link DTO schema {0:?}: its declaration differs from the installation")]
    DtoSchema(DefinitionId),

    #[error("compact lineage native slot limit exceeded")]
    NativeSlotLimit,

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

    pub(super) fn index(self) -> u32 {
        self.0
    }

    fn from_wire(wire: FunctionRef) -> Self {
        Self::new(wire.index() as u32)
    }
}

/// The linker tags exact-epoch targets in its private copy of the 24-bit
/// operand. Wire bytecode never uses this tag or addresses stable slots.
const EXACT_BODY: u32 = 1 << 23;
const _: () = assert!(MAX_FUNCTIONS <= EXACT_BODY as usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    pub(super) aggregates: AggregateContracts,
    pub(super) dto_schemas: DtoSchemas,
    pub(super) compiled: CompiledCode,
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

/// A retained member slot qualified by the actor's execution lineage.
#[derive(Clone, Copy)]
pub(crate) struct NativeMemberEntry {
    pub(crate) lineage: u64,
    pub(crate) slot: u32,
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
    natives: NativeDispatch,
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
        source: ViewId,
        call: InterfaceCall,
    ) -> Option<InterfaceTarget> {
        self.interfaces.method(application, source, call)
    }

    pub(super) fn interface_view(
        &self,
        application: u32,
        source: ViewId,
        target: ViewId,
    ) -> Option<u32> {
        self.interfaces.select_view(application, source, target)
    }

    pub(super) fn static_bindings(&self) -> &[StaticBinding] {
        &self.statics
    }

    /// Installation to use when creating the actor-local Host store. A reload
    /// preserves this installation, so existing actors keep their stores.
    pub(super) fn host_bindings(&self) -> Option<&HostBindings> {
        self.host.bindings()
    }

    pub(super) fn native_call(&self, slot: u32) -> &PreparedNativeCall {
        self.natives.get(slot)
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
/// Retained demands describe checked routes in the supported Compact product,
/// not code ownership or a closed Native/Host call graph.
#[derive(Debug)]
pub(super) struct LineageReloadState {
    root: ModuleIdentity,
    facts: ReloadFacts,
    demands: RetainedDemands,
    slots: FunctionSlots,
    static_slots: StaticSlots,
    static_evidence: StaticReloadEvidence,
    interface_slots: InterfaceSlots,
    native_slots: NativeSlots,
    native_bindings: Option<Arc<NativeBindings>>,
    jit: JitPreparationConfig,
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

#[derive(Default)]
pub(super) struct Bindings {
    pub(super) host: Option<Arc<HostBindings>>,
    pub(super) native: Option<Arc<NativeBindings>>,
}

#[cfg(test)]
impl Bindings {
    pub(super) fn host(bindings: Arc<HostBindings>) -> Self {
        Self {
            host: Some(bindings),
            native: None,
        }
    }
}

impl StagedProgram {
    #[cfg(test)]
    pub(super) fn link(
        product: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        Self::link_with_bindings(product, Bindings::default(), cancel)
    }

    #[cfg(test)]
    pub(super) fn link_with_bindings(
        product: VerifiedCompactProgram,
        bindings: Bindings,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        Self::link_initial(product, bindings, &JitPreparationConfig::default(), cancel)
    }

    pub(super) fn link_initial(
        product: VerifiedCompactProgram,
        bindings: Bindings,
        jit: &JitPreparationConfig,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        Self::link_against(
            product,
            None,
            HostInstallation::new(bindings.host),
            bindings.native,
            CodePreparation::Jit(jit),
            cancel,
        )
    }

    pub(super) fn link_aot(
        product: VerifiedCompactProgram,
        image: JitImage,
        require_entry: bool,
        bindings: Bindings,
        cancel: &CancellationToken,
    ) -> Result<Self, AotAdmissionError> {
        poll(cancel)?;
        let expected = product.program().functions.len();
        let actual = image.body_count();
        if actual != expected {
            return Err(AotAdmissionError::BodyTableSize { expected, actual });
        }
        let linked = Self::link_against(
            product,
            None,
            HostInstallation::new(bindings.host),
            bindings.native,
            CodePreparation::AotMount {
                image,
                require_entry,
            },
            cancel,
        )?;
        let image = &linked.image;
        if require_entry
            && image
                .entry()
                .and_then(|slot| image.body_index(slot))
                .filter(|index| image.code.body(*index).is_some_and(|body| !body.is_async))
                .and_then(|index| image.code.compiled.entry(index))
                .is_none()
        {
            return Err(AotAdmissionError::WrongEntry);
        }
        Ok(linked)
    }

    pub(super) fn check_successor(&self, cancel: &CancellationToken) -> Result<(), LinkError> {
        poll(cancel)?;
        if self.image.code.compiled.requires_aot_entry() {
            return Err(LinkError::RequiredAotUpdate);
        }
        Ok(())
    }

    pub(super) fn prepare_successor(
        &self,
        cancel: &CancellationToken,
        prepare: impl FnOnce(&ProgramImage) -> Result<CompactProgram, LinkError>,
    ) -> Result<Self, LinkError> {
        self.check_successor(cancel)?;
        let draft = prepare(&self.image)?;
        let verified = VerifiedCompactProgram::new(draft, cancel).map_err(|error| match error {
            VerifyError::Cancelled => LinkError::Cancelled,
            error => LinkError::CandidateVerification(error),
        })?;
        self.prepare_verified_successor(verified, cancel)
    }

    pub(super) fn retained_requirements(&self) -> (&DemandEnvelope, &[NamedDeclaration]) {
        self.reload.demands.for_lowering()
    }

    pub(super) fn prepare_verified_successor(
        &self,
        verified: VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        self.check_successor(cancel)?;
        let code = if self.image.code.compiled.is_aot() {
            CodePreparation::AotFallbackSuccessor
        } else {
            CodePreparation::Jit(&self.reload.jit)
        };
        Self::link_against(
            verified,
            Some(self),
            self.image.host.clone(),
            self.reload.native_bindings.clone(),
            code,
            cancel,
        )
    }

    fn link_against(
        product: VerifiedCompactProgram,
        previous: Option<&Self>,
        host: HostInstallation,
        native_bindings: Option<Arc<NativeBindings>>,
        code: CodePreparation<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        poll(cancel)?;
        let program = product.program();
        let root = program.modules[program.root.index()].identity.clone();
        let dto_schemas = match &native_bindings {
            Some(bindings) => bindings.dtos.admit(&program.modules, cancel)?,
            None => DtoSchemas::default(),
        };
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
        let facts = ReloadFacts::capture(program, cancel)?;
        let plan = ReloadPlan::new(previous, &facts, program, cancel)?;
        if let Some(base) = previous {
            plan.check(&base.reload.facts, &facts, &root, cancel)?;
        }
        let publication =
            PublicationDemands::project(&program.update_evidence, &plan.candidate, cancel)?;
        let reload = previous.map(|_| &plan);
        let slots = SlotPlan::new(program, previous, reload, cancel)?;
        let entry = program.exports.entry.as_ref().map(|declaration| {
            slots.by_identity[&ConcreteFunctionIdentity {
                declaration: declaration.clone(),
                arguments: Vec::new(),
                generated: None,
            }]
        });
        let wire_entry = entry
            .and_then(|slot| slots.stable_to_body[slot.index()])
            .map(|body| FunctionRef::new(body.index() as usize));
        let (compiled, jit) = code.prepare(&product, wire_entry, cancel)?;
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
        let static_evidence = StaticReloadEvidence::take(&mut program.update_evidence, cancel)?;

        let (static_slots, statics) = StaticSlots::link(&program, previous, reload, cancel)?;
        if let Some(base) = previous {
            static_evidence.check_reload(&base.reload.static_evidence, &plan, cancel)?;
        }
        let mut interface_link = InterfaceLink::new(
            &program.modules,
            &program.functions,
            &vtable_abis,
            previous,
            reload,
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
        if let Some(base) = previous {
            aggregates.check_reload(&base.image.code.aggregates, &plan, cancel)?;
        }
        let mut natives = AdmittedNatives::link(
            &program,
            native_bindings.as_deref(),
            previous.map(|base| (&base.reload.native_slots, base.image.native_storage())),
            &plan,
            &NativeTargets::new(&program, &slots, &interface_link, &aggregates, cancel)?,
            cancel,
        )?;
        natives.require_calls(&program, &owners, &decoded, cancel)?;
        let interfaces =
            interface_link.resolve(&program.modules, &natives.imports, previous, cancel)?;
        let demands = publication.check(
            &program,
            &vtable_abis,
            &natives.imports,
            &facts,
            plan,
            cancel,
        )?;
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
                    parks,
                    tail_calls: &self_tail_calls[i],
                },
                BodyLink {
                    slots: &slots,
                    statics: &static_slots,
                    module: &program.modules[owner],
                    linked: &mut modules[owner],
                    interfaces: &mut interface_link,
                    natives: &natives.imports[owner],
                },
                cancel,
            )?);
        }
        let interface_slots = interface_link.finish();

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
                    aggregates,
                    dto_schemas,
                    compiled,
                }),
                literals,
                active_funcs,
                interfaces,
                statics,
                host,
                natives: natives.dispatch,
                entry,
            }),
            reload: Arc::new(LineageReloadState {
                root,
                facts,
                demands,
                slots: slots.by_identity,
                static_slots,
                static_evidence,
                interface_slots,
                native_slots: natives.slots,
                native_bindings,
                jit,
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

    /// Resolve a verified public path, then require a closed named body.
    pub(super) fn bind_export(&self, path: &str) -> Option<NamedEntry> {
        let declaration = self
            .reload
            .facts
            .exports()
            .function(&self.reload.root, path)?;
        self.bind_named(&ConcreteFunctionIdentity {
            declaration,
            arguments: Vec::new(),
            generated: None,
        })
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
    interfaces: &'a mut InterfaceLink<'module>,
    natives: &'a [NativeAdmission],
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
    /// One resolved record per word of the verified body. Every word of an
    /// instruction repeats that instruction, so a word PC indexes directly and
    /// all word-PC identities of the wire body are unchanged.
    instructions: Box<[PreparedInstruction]>,
    /// Link-resolved operand per word, parallel to `instructions`. Zero except
    /// at a `RemI32Imm` site with a reducible divisor, where it is the
    /// multiplier of [`vm::numeric::remainder_multiplier`].
    resolved: Box<[u32]>,
    aggregate_sites: Box<[AggregateSite]>,
    numeric_sites: Box<[NumericEvaluation]>,
    hash_plans: Box<[Option<HashPlan>]>,
    closure_types: Box<[Option<Ty>]>,
    interface_calls: Box<[InterfaceCall]>,
    interface_views: Box<[Option<ViewId>]>,
    switches: Box<[PreparedSwitch]>,
    constants: Constants,
    origins: Box<[PcOrigin]>,
    debug_locals: Box<[DebugLocal]>,
    debug_local_types: Box<[Option<Ty>]>,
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
        let mut numeric_sites = Vec::new();
        let mut hash_plans = Vec::new();
        let mut closure_types = Vec::new();
        let interface_calls = body
            .interface_calls
            .iter()
            .map(|contract| link.interfaces.call(contract, cancel))
            .collect::<Result<_, _>>()?;
        let mut interface_views = Vec::new();
        let mut host_fields = BodyHostFields::default();
        let mut tuple_sites = TupleSites::default();
        for instruction in facts.decoded {
            poll(cancel)?;
            if instruction.start_pc < entry_pc {
                // The verifier treats CaptureRef/Scalar as a prefix declaration,
                // not executable code. The VM binds it at frame admission.
                continue;
            }
            if !dispatch::supports(instruction.opcode) {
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
                Operands::CallDirect { target, .. } if instruction.opcode == Opcode::CallDirect => {
                    let target = link.slots.wire_to_stable[target as usize]
                        .expect("verified named direct target");
                    *last = Extension(*last)
                        .replace_function_target(target.index() as u32)
                        .ok_or(LinkError::FunctionSlotLimit)?;
                }
                Operands::CallNative { import, .. } => {
                    let NativeAdmission::Ordinary(slot) = link.natives[import as usize] else {
                        unreachable!("verified ordinary native operand and linked import");
                    };
                    *last = Extension(*last)
                        .replace_function_target(slot)
                        .ok_or(LinkError::NativeSlotLimit)?;
                }
                Operands::RangeBound { import, .. } => {
                    let NativeAdmission::RangeBound(kind) = link.natives[import as usize] else {
                        unreachable!("verified fixed RangeBound import");
                    };
                    // The checked Bound layout fixes all variant tags and payloads.
                    *last = Extension::for_range(kind).0;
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
                    *last = CompactOp(link.interfaces.table(&link.module.identity, table));
                }
                Operands::Ab { a, b } if instruction.opcode == Opcode::UpcastInterface => {
                    link.interfaces
                        .remember_view(&mut interface_views, &body.refs, a)?;
                    link.interfaces
                        .remember_view(&mut interface_views, &body.refs, b)?;
                }
                Operands::CallInterface { receiver, .. } => {
                    link.interfaces
                        .remember_view(&mut interface_views, &body.refs, receiver)?;
                }
                Operands::Field { field, .. }
                    if matches!(
                        instruction.opcode,
                        Opcode::HostGetFieldScalar
                            | Opcode::HostGetFieldRef
                            | Opcode::HostSetFieldScalar
                            | Opcode::HostSetFieldRef
                    ) =>
                {
                    *last = CompactOp(host_fields.link(field, &mut link.linked.host)?);
                }
                Operands::Numeric { op, .. } => {
                    let evaluation = op.contract().expect("verified numeric contract").evaluation;
                    let site = if let Some(site) = float_site(evaluation) {
                        site
                    } else {
                        let index = u32::try_from(numeric_sites.len())
                            .expect("verified product bounds numeric sites by its word count");
                        numeric_sites.push(evaluation);
                        index
                    };
                    *last = CompactOp(site);
                }
                Operands::Abc { b, c, .. }
                    if instruction.opcode == Opcode::HashValue
                        && matches!(HashInput::decode(c), Some(HashInput::Tuple)) =>
                {
                    if hash_plans.is_empty() {
                        hash_plans.resize_with(body.refs.len(), || None);
                    }
                    if hash_plans[b as usize].is_none() {
                        hash_plans[b as usize] = Some(HashPlan::new(
                            body.refs[b as usize].semantic_type(),
                            cancel,
                        )?);
                    }
                }
                operands => {
                    let site = match link.linked.aggregates.site(operands) {
                        Some(site) => Some(site),
                        None => tuple_sites.site(&body.refs, operands, cancel)?,
                    };
                    if let Some(site) = site {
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
        let (ref_param_count, scalar_param_count) = body.param_counts();
        let mut debug_local_types = Vec::with_capacity(body.debug.locals.len());
        for local in &body.debug.locals {
            poll(cancel)?;
            let bank = match local.bank {
                SlotBank::Ref => &body.refs,
                SlotBank::Scalar => &body.scalars,
            };
            debug_local_types.push(match &bank[usize::from(local.slot)] {
                SlotType::Value(ty) => Some(ty.clone()),
                SlotType::Cell(_) => None,
            });
        }
        // Resolve the framing of the relocated words once. The capture prefix
        // is not executed, but it keeps its records like every other word.
        let mut instructions = Vec::with_capacity(body.words.len());
        let mut resolved = Vec::with_capacity(body.words.len());
        for instruction in facts.decoded {
            poll(cancel)?;
            let framing = InstructionWords::at(&body.words, instruction.start_pc)
                .expect("verified compact instruction framing")
                .resolve();
            let operand = if framing.opcode == Opcode::RemI32Imm {
                remainder_multiplier(framing.imm()).unwrap_or(0)
            } else {
                0
            };
            let span = instruction.next_pc - instruction.start_pc;
            instructions.extend(repeat_n(framing, span));
            resolved.extend(repeat_n(operand, span));
        }
        for candidate in facts.tail_calls {
            poll(cancel)?;
            instructions[candidate.call_pc].certify_self_tail();
        }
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
            instructions: instructions.into_boxed_slice(),
            resolved: resolved.into_boxed_slice(),
            aggregate_sites: aggregate_sites.into_boxed_slice(),
            numeric_sites: numeric_sites.into_boxed_slice(),
            hash_plans: hash_plans.into_boxed_slice(),
            closure_types: closure_types.into_boxed_slice(),
            interface_calls,
            interface_views: interface_views.into_boxed_slice(),
            switches,
            constants: link.linked.constants.clone(),
            origins: body.debug.origins.into_boxed_slice(),
            debug_locals: body.debug.locals.into_boxed_slice(),
            debug_local_types: debug_local_types.into_boxed_slice(),
            parks: facts.parks,
            host_fields: host_fields.finish(),
        })
    }

    /// Fetch the record at an already verified logical start, including its
    /// `Wide` prefix and extension word.
    #[inline]
    pub(super) fn instruction(&self, pc: usize) -> PreparedInstruction {
        self.instructions[pc]
    }

    /// The same record by reference, for a loop that reads only the lanes an
    /// opcode uses.
    #[inline]
    pub(super) fn record(&self, pc: usize) -> &PreparedInstruction {
        &self.instructions[pc]
    }

    /// The link-resolved operand of the instruction at `pc`.
    #[inline]
    pub(super) fn resolved(&self, pc: usize) -> u32 {
        self.resolved[pc]
    }

    /// Number of words in the body, which is also the record table's length.
    #[cfg(test)]
    pub(super) fn word_count(&self) -> usize {
        self.instructions.len()
    }

    #[cfg(test)]
    pub(super) fn packed_instructions(&self) -> impl Iterator<Item = PreparedInstruction> + '_ {
        let mut pc = self.entry_pc as usize;
        std::iter::from_fn(move || {
            if pc >= self.instructions.len() {
                return None;
            }
            let instruction = self.instructions[pc];
            pc = instruction.next_pc(pc);
            Some(instruction)
        })
    }

    /// Metadata for a linked aggregate construction, read, or write.
    pub(super) fn aggregate_site(&self, index: u32) -> AggregateSite {
        self.aggregate_sites[index as usize]
    }

    pub(super) fn numeric_site(&self, index: u32) -> NumericEvaluation {
        self.numeric_sites[index as usize]
    }

    pub(super) fn hash_plan(&self, source: u32) -> &HashPlan {
        self.hash_plans[source as usize]
            .as_ref()
            .expect("linked tuple hash plan")
    }

    pub(super) fn closure_type(&self, receiver: u32) -> &Ty {
        self.closure_types[receiver as usize]
            .as_ref()
            .expect("verified closure receiver type")
    }

    pub(super) fn interface_call(&self, contract: u32) -> InterfaceCall {
        self.interface_calls[contract as usize]
    }

    pub(super) fn interface_view(&self, register: u32) -> ViewId {
        self.interface_views[register as usize].expect("verified interface view slot")
    }

    pub(super) fn switch_offset(&self, table: u32, selector: u64) -> i64 {
        self.switches[table as usize].offset(selector)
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

    /// Exact value type of a verified watch record; internal cells stay opaque.
    pub(super) fn debug_local_type(&self, index: usize) -> Option<&Ty> {
        self.debug_local_types[index].as_ref()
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
