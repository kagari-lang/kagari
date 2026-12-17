//! Private linking of verified KBC2 bodies into immutable execution images.

use std::{
    collections::{HashMap, HashSet},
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
    program::{CompactFunction, CompactModule, CompactProgram, DebugLocal},
    verify::{
        ClosureEntry, ParkLiveness, SelfTailCall, VerifiedCompactParts, VerifiedCompactProgram,
        VerifyError, groups::Groups, inline::InlineTarget, iteration::Iteration,
        layout::ModuleLayout,
    },
    word::{
        CompactOp, DecodedInstruction, Opcode, Operands,
        hashing::HashInput,
        read::{Extension, Lanes, PreparedInstruction},
    },
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    declarations::collection::CollectionDemand,
    decode_limits::MAX_FUNCTIONS,
    exec_types::{ConcreteFunctionIdentity, named::NamedDeclaration},
    ids::FunctionRef,
    layout::{storage::PackedEnums, transport::GroupLayout},
    native_bundle::UpdateMode,
    numeric_exec::payload::operation::ScalarOperation,
    roots::LocalRoots,
    statics::StaticDescriptor,
    updates::{DemandEnvelope, limits::UpdateError},
};
use kagari_types::{arithmetic::OverflowPolicy, callable::Signature, ty::Ty};
use thiserror::Error;

use self::{
    aggregate::{AggregateContracts, AggregateSite, ModuleAggregates, TupleSites},
    closure_tags::ClosureTags,
    compiled::{CodePreparation, CompiledCode, ProjectionFacts},
    constants::Constants,
    control::{Projection, StorageSite, StorageSites},
    demand::{PublicationDemands, RetainedDemands},
    entry::{CollectionBindings, EntryLink},
    fixed::FixedSelection,
    frame::{FrameLayout, PreparedGroups},
    hashing::HashPlan,
    host::{BodyHostFields, HostFields, HostInstallation, ModuleHostFields},
    inline::InlineAction,
    interfaces::{
        InterfaceCall, InterfaceLink, InterfaceSlots, InterfaceTables, InterfaceTarget, ViewId,
        methods::MethodTable,
    },
    native::{
        AdmittedNatives, NativeAdmission, NativeDispatch, NativeProviders, NativeSlots,
        NativeTargets,
    },
    reload::{ReloadFacts, ReloadPlan},
    retained::{Retained, Template},
    statics::{StaticReloadEvidence, StaticSlots},
    symbols::{ImageSymbols, MethodSymbols, MethodVersion},
};
use super::{
    compact::jit::{JitPreparationConfig, JitPreparationError},
    heap::{GcError, strings::StringLiteralPool},
    host::{BoundHostField, HostBindings, HostFault},
    native::binding::{NativeBindings, NativeLinkFault, PreparedNativeCall},
    vm::{dispatch, dto::schema::DtoSchemas},
};

pub(super) mod aggregate;
pub(crate) mod aot;
mod closure_tags;
pub(crate) mod compiled;
mod constants;
mod control;
mod demand;
pub(crate) mod entry;
mod fixed;
mod frame;
pub(super) mod hashing;
mod host;
pub(super) mod inline;
pub(super) mod interfaces;
mod native;
pub(super) mod numeric;
pub(crate) mod reflection;
mod reload;
mod retained;
mod slots;
mod statics;
pub(super) mod symbols;

#[cfg(test)]
pub(super) mod tests;

static NEXT_IMAGE_ID: AtomicU64 = AtomicU64::new(1);

type FunctionSlots = HashMap<ConcreteFunctionIdentity, FunctionRef>;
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

    #[error("a static AOT installation does not accept script updates")]
    StaticAotUpdate,

    #[error("cannot establish compact declaration correspondence: {0}")]
    ReloadIdentity(DefinitionReferenceError),

    #[error("reload removed module {0}")]
    MissingModule(ModuleIdentity),

    #[error("reload removed or changed declaration {0:?}")]
    IncompatibleDeclaration(DefinitionId),

    #[error("reload changed the installed library implementation of {0:?}")]
    FixedImplementation(DefinitionId),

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

    #[error("reload changes integer overflow policy from {installed:?} to {candidate:?}")]
    IncompatibleOverflowPolicy {
        installed: OverflowPolicy,
        candidate: OverflowPolicy,
    },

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

    #[error("cannot link {operation} for {demand}")]
    DtoCollection {
        demand: Box<CollectionDemand>,
        operation: &'static str,
    },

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
#[derive(Debug)]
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
    // A successful link must fill every inherited named slot; only staging has holes.
    active_funcs: Box<[ActiveSlot]>,
    pub(super) aggregates: AggregateContracts,
    pub(super) packed_enums: PackedEnums,
    pub(super) dto_schemas: DtoSchemas,
    pub(super) collections: CollectionBindings,
    pub(super) compiled: CompiledCode,
    closure_tags: Option<ClosureTags>,
    templates: Vec<Template>,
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

    /// The physical contract expected by a direct call in this exact lease.
    pub(super) fn function(&self, slot: FunctionRef) -> Option<&PreparedFunc> {
        self.body(self.active_funcs.get(slot.index())?.body)
    }

    /// Resolve the logical slot in this lease before choosing the physical
    /// view. An older caller may request a view this image no longer needs.
    pub(super) fn direct_target(
        &self,
        slot: FunctionRef,
        managed: bool,
    ) -> Option<(BodyIndex, &PreparedFunc)> {
        let active = self.active_funcs.get(slot.index())?;
        let index = if managed { active.entry() } else { active.body };
        Some((index, self.body(index)?))
    }

    pub(super) fn body(&self, index: BodyIndex) -> Option<&PreparedFunc> {
        self.bodies.get(index.0 as usize)
    }
}

#[derive(Debug)]
struct ActiveSlot {
    body: BodyIndex,
    managed: Option<BodyIndex>,
    // The native leaf directory carries only a slot. Every live caller
    // from this lineage must agree on its physical calling convention.
    uniform_transport: bool,
    // A named function value can survive and invoke any successor
    // by slot, even when no current instruction takes its address.
    named_callable: bool,
    // A sibling draft may reuse this slot, but never this introduction ID.
    introduced_in: u64,
}

impl ActiveSlot {
    /// Named ingress uses the logical signature, including a reflected
    /// receiver and any DTO arguments. Only a verified direct caller can
    /// select the grouped view of the same declaration.
    fn entry(&self) -> BodyIndex {
        self.managed.unwrap_or(self.body)
    }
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
    pub(super) overflow: OverflowPolicy,
    pub(super) code: Arc<CodeLease>,
    pub(super) retained: Retained,
    literals: StringLiteralPool,
    interfaces: InterfaceTables,
    pub(super) methods: MethodTable,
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

    pub(super) fn body_index(&self, slot: FunctionRef) -> Option<BodyIndex> {
        Some(self.code.active_funcs.get(slot.index())?.entry())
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
        self.code.active_funcs.len()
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
    fixed_bodies: fixed::FixedBodies,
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

    pub(super) fn prepare_successor(
        &self,
        cancel: &CancellationToken,
        prepare: impl FnOnce(&ProgramImage) -> Result<CompactProgram, LinkError>,
    ) -> Result<Self, LinkError> {
        self.prepare_verified_successor(cancel, |_, _| {
            let draft = prepare(&self.image)?;
            VerifiedCompactProgram::new(draft, cancel).map_err(|error| match error {
                VerifyError::Cancelled => LinkError::Cancelled,
                error => LinkError::CandidateVerification(error),
            })
        })
    }

    /// Admit the bytecode update against this exact snapshot before acquiring input.
    pub(super) fn prepare_verified_successor<E: From<LinkError>>(
        &self,
        cancel: &CancellationToken,
        build: impl FnOnce(&DemandEnvelope, &[NamedDeclaration]) -> Result<VerifiedCompactProgram, E>,
    ) -> Result<Self, E> {
        poll(cancel)?;
        let code = match &self.image.code.compiled {
            CompiledCode::Aot(Some(mount)) if mount.updates == UpdateMode::Static => {
                return Err(LinkError::StaticAotUpdate.into());
            }
            CompiledCode::Aot(Some(mount)) if mount.require_entry => {
                return Err(LinkError::RequiredAotUpdate.into());
            }
            CompiledCode::Aot(_) => CodePreparation::Aot(None),
            _ => CodePreparation::Jit(&self.reload.jit),
        };
        let (demands, headers) = self.reload.demands.for_lowering();
        let verified = build(demands, headers)?;
        Self::link_against(
            verified,
            Some(self),
            self.image.host.clone(),
            self.reload.native_bindings.clone(),
            code,
            cancel,
        )
        .map_err(E::from)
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
        let overflow = program.overflow;
        if let Some(base) = previous
            && base.image.overflow != overflow
        {
            return Err(LinkError::IncompatibleOverflowPolicy {
                installed: base.image.overflow,
                candidate: overflow,
            });
        }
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
        let plan = ReloadPlan::new(previous, &facts, &product, cancel)?;
        if let Some(base) = previous {
            plan.check(&base.reload, &facts, &root, cancel)?;
        }
        let fixed = FixedSelection::admit(
            native_bindings.as_deref(),
            &product,
            code.supports_iteration(),
            previous.map(|base| (&base.reload.fixed_bodies, &plan)),
            cancel,
        )?;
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
        let providers = NativeProviders::link(program, native_bindings.as_deref(), cancel)?;
        let mut named = slots.inherited_named(previous, cancel)?;
        let (
            parts,
            ProjectionFacts {
                mut projected,
                mut local_roots,
            },
        ) = code.bind(product, &providers, &fixed, &named, cancel)?;
        let VerifiedCompactParts {
            mut program,
            iterations,
            groups,
            managed_views,
            layouts,
            packed_enums,
            decoded,
            owners,
            vtable_abis,
            known_receivers,
            field_reuses,
            closures,
            park_liveness,
            self_tail_calls,
            mut inline_targets,
            ..
        } = parts;
        let fixed_bodies = fixed.take(&mut program, cancel)?;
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
            layouts,
            &mut aggregates,
            &mut literals,
            &host,
            cancel,
        )?;
        if let Some(base) = previous {
            aggregates.check_reload(&base.image.code.aggregates, &plan, cancel)?;
            plan.check_array_layouts(&base.image.code.packed_enums, &packed_enums, cancel)?;
        }
        let mut natives = AdmittedNatives::link(
            &program,
            providers,
            previous.map(|base| &base.reload.native_slots),
            &plan,
            &NativeTargets::new(
                &program,
                &slots,
                &interface_link,
                &aggregates,
                &packed_enums,
                cancel,
            )?,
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
        let documents = symbols::documents(
            program
                .source_manifest
                .map_or_else(Vec::new, |manifest| manifest.documents),
            cancel,
        )?;
        let image_id = NEXT_IMAGE_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| LinkError::IdentityExhausted)?;
        let symbols = Arc::new(ImageSymbols {
            image_id,
            epoch,
            documents,
        });
        // Body linking consumes and relocates the original words. Each
        // additional view uses the same literals, declarations and slot.
        let declared = program.functions.len();
        for source in &managed_views {
            poll(cancel)?;
            program
                .functions
                .push(program.functions[source.index()].clone());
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
                    iteration: iterations.get(&FunctionRef::new(i)),
                    groups: groups.get(&FunctionRef::new(i)),
                    inline_target: inline_targets[i].take(),
                    decoded: &decoded[i],
                    closure: closures[i].as_ref(),
                    parks,
                    roots: local_roots[i].take(),
                    tail_calls: &self_tail_calls[i],
                },
                BodyLink {
                    overflow,
                    symbols: &symbols,
                    slots: &slots,
                    named: &mut named,
                    statics: &static_slots,
                    module: &program.modules[owner],
                    linked: &mut modules[owner],
                    packed_enums: &packed_enums,
                    interfaces: &mut interface_link,
                    natives: &natives.imports[owner],
                },
                cancel,
            )?);
        }
        let closure_tags = ClosureTags::link(previous, &projected, &mut bodies, cancel)?;
        let mut active_funcs = slots.active_slots(previous, image_id, &bodies, &named, cancel)?;
        for (offset, source) in managed_views.iter().enumerate() {
            poll(cancel)?;
            let slot = slots.wire_to_stable[source.index()].expect("named ordinary target");
            let active = &mut active_funcs[slot.index()];
            active.managed = Some(BodyIndex::new((declared + offset) as u32));
            active.uniform_transport = false;
        }
        code.specialize(
            &mut projected,
            &bodies,
            &slots,
            &active_funcs,
            &natives.dispatch,
            cancel,
        )?;
        let methods = interface_link.method_table(
            &program.modules,
            &vtable_abis,
            &interfaces,
            &active_funcs,
            &mut projected,
            cancel,
        )?;
        let (compiled, jit) = code.prepare(&mut projected, wire_entry, cancel)?;
        let (templates, retained) = Retained::link(
            previous,
            &compiled,
            &jit,
            projected,
            &bodies,
            &active_funcs,
            cancel,
        )?;
        let interface_slots = interface_link.finish();

        poll(cancel)?;
        let lineage_id = previous.map_or(image_id, |base| base.image.code.lineage_id());
        let collections = EntryLink {
            lineage_id,
            active: &active_funcs,
            slots: &slots.by_identity,
            bodies: &bodies,
            facts: &facts,
        }
        .collections(&dto_schemas, cancel)?;
        control::select_calls(
            &mut bodies,
            &active_funcs,
            &known_receivers,
            &field_reuses,
            &interfaces,
            cancel,
        )?;
        Ok(Self {
            base_image_id: previous.map(|base| base.image.image_id()),
            static_prefix: previous.map_or(0, |base| base.image.static_bindings().len()),
            image: Arc::new(ProgramImage {
                overflow,
                code: Arc::new(CodeLease {
                    image_id,
                    lineage_id,
                    epoch,
                    bodies: bodies.into_boxed_slice(),
                    active_funcs,
                    aggregates,
                    packed_enums,
                    dto_schemas,
                    collections,
                    compiled,
                    closure_tags,
                    templates,
                }),
                retained,
                literals,
                interfaces,
                methods,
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
                fixed_bodies,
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
}

struct SlotPlan {
    /// Stable prefix addressable by callers from prior images.
    inherited: usize,
    by_identity: FunctionSlots,
    wire_to_stable: Vec<Option<FunctionRef>>,
    stable_to_body: Vec<Option<BodyIndex>>,
}

#[derive(Debug)]
pub(super) struct WatchType {
    pub(super) ty: Ty,
    pub(super) group: Option<(u16, GroupLayout)>,
}

struct BodyFacts<'a> {
    wire: FunctionRef,
    iteration: Option<&'a Iteration>,
    groups: Option<&'a Groups>,
    inline_target: Option<InlineTarget>,
    decoded: &'a [DecodedInstruction],
    closure: Option<&'a ClosureEntry>,
    parks: Box<[ParkLiveness]>,
    roots: Option<Arc<LocalRoots>>,
    tail_calls: &'a [SelfTailCall],
}

struct BodyLink<'a, 'module> {
    overflow: OverflowPolicy,
    symbols: &'a Arc<ImageSymbols>,
    slots: &'a SlotPlan,
    named: &'a mut HashSet<FunctionRef>,
    statics: &'a StaticSlots,
    module: &'a CompactModule,
    linked: &'a mut LinkModule<'module>,
    packed_enums: &'a PackedEnums,
    interfaces: &'a mut InterfaceLink<'module>,
    natives: &'a [NativeAdmission],
}

/// Instruction ordinal local to one linked body. A call or await stays at
/// its executing site until successful completion commits the continuation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ExecPc(u32);

impl ExecPc {
    #[inline]
    pub(super) fn next(self) -> Self {
        Self(self.0 + 1)
    }

    #[inline]
    pub(super) fn branch(instruction: &PreparedInstruction) -> Self {
        Self(instruction.branch_target() as u32)
    }
}

/// The checked local type and an optional same-image generated body.
/// A single reaching constructor fixes the body, not the contents.
#[derive(Debug, Clone)]
pub(super) struct ClosureSite {
    pub(super) ty: Ty,
    pub(super) exact: Option<BodyIndex>,
}

/// Per-image physical frame contract and linked executable body.
#[derive(Debug)]
pub(super) struct PreparedFunc {
    pub(super) inline_action: Option<InlineAction>,
    pub(super) local_refs: usize,
    pub(super) local_roots: Option<Arc<LocalRoots>>,
    pub(super) local_scalars: usize,
    /// Physical reference and scalar spans, including outgoing storage.
    /// Each is the sum of a verified local count and a u16 outgoing count.
    pub(super) bank_extents: [usize; 2],
    pub(super) ref_param_count: usize,
    pub(super) scalar_param_count: usize,
    groups: Option<Box<PreparedGroups>>,
    /// Hidden ref/scalar prefixes, separate from the user signature. `Some`
    /// also distinguishes zero-capture generated bodies from named values.
    pub(super) closure_captures: Option<[usize; 2]>,
    /// Dispatch identity held by this lease, or zero for ordinary lookup.
    pub(super) closure_tag: u16,
    pub(super) signature: Signature,
    pub(super) symbols: MethodSymbols,
    pub(super) entry_pc: ExecPc,
    pub(super) is_async: bool,
    /// The installation's policy, also available to a retained or inlined body.
    pub(super) overflow: OverflowPolicy,
    projection: Projection,
    aggregate_sites: Box<[AggregateSite]>,
    numeric_sites: Box<[ScalarOperation]>,
    hash_plans: Box<[Option<HashPlan>]>,
    /// Sorted by local, excluding ordinary reference arrays. Reads and
    /// writes carry their compact table index in the prepared record.
    storage_sites: Box<[StorageSite]>,
    closure_sites: Box<[Option<ClosureSite>]>,
    interface_calls: Box<[InterfaceCall]>,
    interface_views: Box<[Option<ViewId>]>,

    constants: Arc<Constants>,
    debug_locals: Box<[DebugLocal]>,
    debug_local_types: Box<[Option<WatchType>]>,
    host_fields: HostFields,
}

impl PreparedFunc {
    fn link(
        mut body: CompactFunction,
        mut facts: BodyFacts<'_>,
        link: BodyLink<'_, '_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let wire = facts.wire;
        let inline_target = facts.inline_target.take();
        let local_roots = facts.roots.take();
        let closure = facts.closure;
        let entry_pc = closure.map_or(0, |entry| entry.entry_pc());
        let mut aggregate_sites = Vec::new();
        let mut numeric_sites = Vec::new();
        let mut hash_plans = Vec::new();
        let mut storage = StorageSites::default();
        let mut closure_sites = Vec::new();
        let interface_calls = body
            .interface_calls
            .iter()
            .map(|contract| link.interfaces.call(contract, cancel))
            .collect::<Result<_, _>>()?;
        let mut interface_views = Vec::new();
        let mut host_fields = BodyHostFields::default();
        let mut tuple_sites = TupleSites::default();
        for (ordinal, instruction) in facts.decoded.iter().enumerate() {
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

                Operands::MakeFuture { target, .. } => {
                    // This opcode always names an exact body. Dense body order
                    // currently matches wire order; no named-slot lookup applies.
                    let target = BodyIndex::new(target);
                    *last = Extension(*last)
                        .replace_function_target(target.0)
                        .ok_or(LinkError::FunctionSlotLimit)?;
                }
                Operands::MakeClosure { target, .. } => {
                    let wire = FunctionRef::new(target as usize);
                    let target = link.slots.target(wire);
                    if matches!(target, ClosureTarget::Named(_)) {
                        link.named.insert(wire);
                    }
                    *last = Extension(*last)
                        .replace_function_target(target.encode())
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
                Operands::MakeArray { dst, .. } | Operands::Abc { a: dst, .. }
                    if matches!(
                        instruction.opcode,
                        Opcode::MakeArrayScalar
                            | Opcode::ArrayRepeatScalar
                            | Opcode::MakeArrayRef
                            | Opcode::ArrayRepeatRef
                            | Opcode::ArrayGetRef
                            | Opcode::ArraySetRef
                    ) =>
                {
                    storage.array(dst, || {
                        let element = body.refs[dst as usize]
                            .array_element()
                            .expect("verified array");
                        link.packed_enums.array(element)
                    });
                }
                Operands::CallClosure { receiver, .. } => {
                    if closure_sites.is_empty() {
                        closure_sites.resize(body.refs.len(), None);
                    }
                    let SlotType::Value(ty) = &body.refs[receiver as usize] else {
                        unreachable!("verified closure receiver");
                    };
                    closure_sites[receiver as usize].get_or_insert_with(|| ClosureSite {
                        ty: ty.clone(),
                        exact: None,
                    });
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
                Operands::Construct {
                    variant: Some(_), ..
                }
                | Operands::StructFieldWrite { .. }
                | Operands::AggregateRead { .. }
                | Operands::MakeTuple { .. }
                | Operands::TupleField { .. }
                    if facts.groups.is_some_and(|g| g.action(ordinal).is_some()) => {}
                operands => {
                    let site = match operands {
                        Operands::RangeBound { import, layout, .. } => {
                            let NativeAdmission::RangeBound(kind) = link.natives[import as usize]
                            else {
                                unreachable!("verified fixed RangeBound import");
                            };
                            Some(link.linked.aggregates.range_bound(kind, layout))
                        }
                        Operands::MakeTuple { .. } | Operands::TupleField { .. } => {
                            tuple_sites.site(&body.refs, operands, cancel)?
                        }
                        _ => link.linked.aggregates.site(
                            operands,
                            facts.groups.is_some_and(|g| g.action(ordinal).is_some()),
                        ),
                    };
                    if let Some(site) = site {
                        *last = storage.aggregate(operands, site, &mut aggregate_sites);
                        link.linked.aggregates.relocate_read(
                            &mut body.words[instruction.start_pc..instruction.next_pc],
                            operands,
                        );
                    }
                }
            }
        }
        let groups = facts.groups;
        let frame = FrameLayout::new(&body, &facts);
        let storage_sites = storage.finish();
        let projection = Projection::link(
            &body,
            facts,
            &frame,
            &aggregate_sites,
            &storage_sites,
            &mut numeric_sites,
            cancel,
        )?;
        let mut debug_local_types = Vec::with_capacity(body.debug.locals.len());
        for local in &mut body.debug.locals {
            poll(cancel)?;
            let bank = match local.bank {
                SlotBank::Ref => &body.refs,
                SlotBank::Scalar => &body.scalars,
            };
            debug_local_types.push(match &bank[usize::from(local.slot)] {
                SlotType::Value(ty) => Some(WatchType {
                    ty: ty.clone(),
                    group: groups
                        .filter(|_| local.bank == SlotBank::Ref)
                        .and_then(|g| g.watch(local.slot)),
                }),
                SlotType::Cell(_) => None,
            });
            frame.relocate_debug(local);
        }

        let mut prepared = Self {
            inline_action: None,
            local_refs: body.refs.len(),
            local_roots,
            local_scalars: frame.locals(),
            bank_extents: [
                body.refs.len() + usize::from(body.max_out_refs),
                frame.extent(),
            ],
            ref_param_count: frame.ref_params,
            scalar_param_count: frame.scalar_params,
            groups: groups.and_then(PreparedGroups::prepare),
            closure_tag: 0,
            closure_captures: closure.map(|entry| {
                let (refs, scalars) = entry.capture_counts();
                [refs, scalars]
            }),
            signature: body.signature,
            symbols: MethodSymbols {
                version: Arc::new(MethodVersion {
                    function: Arc::new(body.identity),
                    image: Arc::clone(link.symbols),
                }),
                origins: body.debug.origins.into(),
            },
            entry_pc: projection.start(entry_pc),
            is_async: body.is_async,
            overflow: link.overflow,
            projection,
            aggregate_sites: aggregate_sites.into_boxed_slice(),
            numeric_sites: numeric_sites.into_boxed_slice(),
            hash_plans: hash_plans.into_boxed_slice(),
            storage_sites,
            closure_sites: closure_sites.into_boxed_slice(),
            interface_calls,
            interface_views: interface_views.into_boxed_slice(),
            constants: link.linked.constants.clone(),

            debug_locals: body.debug.locals.into_boxed_slice(),
            debug_local_types: debug_local_types.into_boxed_slice(),

            host_fields: host_fields.finish(),
        };
        if prepared.transport().is_none() {
            prepared.inline_action = inline_target.and_then(InlineAction::prepare).or_else(|| {
                if prepared.is_async || closure.is_some() {
                    None
                } else {
                    prepared.projection.conditional_exit()
                }
            });
        }
        Ok(prepared)
    }

    /// Allocation provenance belongs to the executing body, even after reload.
    pub(super) fn epoch(&self) -> u64 {
        self.symbols.version.image.epoch
    }

    pub(super) fn hash_plan(&self, source: u32) -> &HashPlan {
        self.hash_plans[source as usize]
            .as_ref()
            .expect("linked tuple hash plan")
    }

    pub(super) fn closure_site(&self, receiver: u32) -> &ClosureSite {
        self.closure_sites[receiver as usize]
            .as_ref()
            .expect("verified closure receiver type")
    }

    pub(super) fn interface_call(&self, contract: u32) -> InterfaceCall {
        self.interface_calls[contract as usize]
    }

    pub(super) fn interface_view(&self, register: u32) -> ViewId {
        self.interface_views[register as usize].expect("verified interface view slot")
    }

    /// Original watch intervals in this body's unchanged word-PC space.
    pub(super) fn debug_locals(&self) -> &[DebugLocal] {
        &self.debug_locals
    }

    /// Exact value type of a verified watch record; internal cells stay opaque.
    pub(super) fn debug_local_type(&self, index: usize) -> Option<&WatchType> {
        self.debug_local_types[index].as_ref()
    }

    /// Operand of a prepared scalar Host field instruction, not a wire descriptor.
    pub(super) fn host_field(&self, index: u32) -> &BoundHostField {
        self.host_fields.get(index)
    }
}

struct LinkModule<'a> {
    constants: Arc<Constants>,
    aggregates: ModuleAggregates,
    host: ModuleHostFields<'a>,
}

fn link_modules<'a>(
    product_modules: &'a [CompactModule],
    layouts: Vec<ModuleLayout>,
    aggregates: &mut AggregateContracts,
    literals: &mut StringLiteralPool,
    host: &'a HostInstallation,
    cancel: &CancellationToken,
) -> Result<Vec<LinkModule<'a>>, LinkError> {
    let mut modules = Vec::with_capacity(product_modules.len());
    for (module, layout) in product_modules.iter().zip(layouts) {
        poll(cancel)?;

        modules.push(LinkModule {
            constants: Constants::link(modules.len() as u32, module, literals, cancel)?,
            aggregates: aggregates.module(module, layout, cancel)?,
            host: ModuleHostFields::new(module, host.bindings(), cancel)?,
        });
    }
    Ok(modules)
}

fn poll(cancel: &CancellationToken) -> Result<(), LinkError> {
    cancel.check().map_err(|_| LinkError::Cancelled)
}
