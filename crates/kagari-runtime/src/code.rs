//! Private linking of verified KBC2 bodies into immutable execution images.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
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
    evidence::Demands,
    program::{CompactFunction, CompactModule, CompactProgram, DebugLocal, contract::BodyRole},
    verify::{
        ClosureEntry, ParkLiveness, SelfTailCall, VerifiedCompactParts, VerifiedCompactProgram,
        VerifyError, frame::Frame, groups::Groups, iteration::Iteration, layout::ModuleLayout,
    },
    word::{
        CompactOp, DecodedInstruction, Opcode, Operands,
        formatting::BuiltinFormat,
        hashing::HashInput,
        read::{Extension, Lanes, PreparedInstruction},
    },
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    declarations::collection::CollectionDemand,
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
    layout::storage::PackedEnums,
    native_bundle::UpdateMode,
    numeric_exec::payload::operation::ScalarOperation,
    roots::LocalRoots,
    statics::StaticDescriptor,
    updates::UpdateError,
};
use kagari_types::{arithmetic::OverflowPolicy, callable::Signature, ty::Ty};
use thiserror::Error;

use self::{
    aggregate::{AggregateContracts, AggregateSite, ModuleAggregates, TupleSites},
    boundary::Boundary,
    closure_tags::ClosureTags,
    compiled::{CodePreparation, CompiledCode, ProjectionFacts},
    constants::Constants,
    control::{Projection, StorageSite, StorageSites},
    entry::{CollectionBindings, EntryLink},
    fixed::FixedSelection,
    frame::FrameLayout,
    hashing::HashPlan,
    host::{BodyHostFields, HostFields, HostInstallation, ModuleHostFields},
    interfaces::{
        InterfaceCall, InterfaceLink, InterfaceSlots, InterfaceTables, InterfaceTarget, ViewId,
    },
    native::{
        AdmittedNatives, NativeAdmission, NativeDispatch, NativeProviders, NativeSlots,
        NativeTargets,
    },
    reload::ReloadFacts,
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
mod boundary;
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
pub(super) mod interfaces;
mod lease;
mod native;
pub(super) mod numeric;
pub(crate) mod reflection;
mod reload;
mod retained;
mod slots;
mod statics;
pub(super) mod symbols;
mod units;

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

    #[error("reload did not preserve a public namespace, path contract, or entry")]
    IncompatibleExports,

    #[error("retargeted public namespaces exceed comparison expansion allowance")]
    NamespaceComparisonExpansion,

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

    #[error("compact function address does not fit its target representation")]
    FunctionSlotLimit,

    #[error("unable to allocate compact {0}")]
    Allocation(&'static str),

    #[error("compact static slot limit exceeded")]
    StaticSlotLimit,

    #[error("both images must supply a valid reload contract")]
    MissingReloadContract,

    #[error("cannot compare static initializer recipes: {0}")]
    InitializerEvidence(UpdateError),

    #[error("compact retained-demand coverage failed: {0}")]
    RetainedDemand(UpdateError),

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

    fn encode(self) -> Option<u32> {
        let (index, tag) = match self {
            Self::Named(slot) => (slot.index() as u32, 0),
            Self::Exact(body) => (body.0, EXACT_BODY),
        };
        (index < EXACT_BODY).then_some(index | tag)
    }
}

/// Layout provenance carried by actor values and pending DTO conversions.
/// No executable owner is reachable from these records.
#[derive(Debug)]
pub(super) struct Descriptors {
    image_id: u64,
    lineage_id: u64,
    epoch: u64,
    pub(super) aggregates: AggregateContracts,
    pub(super) packed_enums: PackedEnums,
    pub(super) dto_schemas: DtoSchemas,
    pub(super) collections: CollectionBindings,
}

/// A running frame borrows a dispatch root. Escaping VM selections own
/// only the exact unit reachable from that frame's lexical edge.
#[derive(Debug)]
pub(super) struct CodeLease {
    pub(super) descriptors: Arc<Descriptors>,
    storage: Storage,
}

#[derive(Debug)]
enum Storage {
    Root(Box<Dispatch>),
    Unit(units::Unit),
}

#[derive(Debug)]
struct Dispatch {
    bodies: BodyTable,
    active_funcs: Box<[ActiveSlot]>,
    compiled: CompiledCode,
    closure_tags: Option<ClosureTags>,
    templates: Vec<Template>,
}

#[derive(Debug)]
enum BodyTable {
    Vm(Box<[Arc<CodeLease>]>),
    // Native projection still resolves original call boundaries and trap
    // PCs by image-wide ordinal until backend dependency migration (H5).
    Native(Box<[PreparedFunc]>),
}

#[derive(Debug)]
struct ActiveSlot {
    body: BodyIndex,
    // The native leaf directory carries only a slot. Every live caller
    // from this lineage must agree on its physical calling convention.
    uniform_transport: bool,
    // A named function value can survive and invoke any successor
    // by slot, even when no current instruction takes its address.
    named_callable: bool,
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
    pub(super) overflow: OverflowPolicy,
    pub(super) code: Arc<CodeLease>,
    pub(super) retained: Retained,
    literals: StringLiteralPool,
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

    pub(super) fn body_index(&self, slot: FunctionRef) -> Option<BodyIndex> {
        Some(self.code.dispatch().active_funcs.get(slot.index())?.body)
    }

    pub(super) fn function(&self, slot: FunctionRef) -> Option<&PreparedFunc> {
        self.code.body(self.body_index(slot)?)
    }

    pub(super) fn method_rows(&self) -> &[usize] {
        &self.interfaces.rows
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
        self.code.dispatch().active_funcs.len()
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
    demands: Demands,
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
        self.prepare_verified_successor(cancel, |_| {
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
        build: impl FnOnce(&Demands) -> Result<VerifiedCompactProgram, E>,
    ) -> Result<Self, E> {
        poll(cancel)?;
        let code = match self.image.code.compiled() {
            CompiledCode::Aot(Some(mount)) if mount.updates == UpdateMode::Static => {
                return Err(LinkError::StaticAotUpdate.into());
            }
            CompiledCode::Aot(Some(mount)) if mount.require_entry => {
                return Err(LinkError::RequiredAotUpdate.into());
            }
            CompiledCode::Aot(_) => CodePreparation::Aot(None),
            _ => CodePreparation::Jit(&self.reload.jit),
        };
        let verified = build(&self.reload.demands)?;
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
        // Check the cell schema before comparing its initializer. Retyping
        // a cell can also change the recipe and its outgoing dependencies.
        let (static_slots, statics) = StaticSlots::link(program, previous, cancel)?;
        let facts = ReloadFacts::capture(program, cancel)?;
        let (demands, static_evidence) =
            demand::capture(&product, previous.map(|base| &base.reload.demands), cancel)?;
        if let Some(base) = previous {
            static_evidence.check_reload(&base.reload.static_evidence, cancel)?;
            facts.check(
                &base.reload.facts,
                &base.image.code.descriptors.aggregates,
                &product,
                cancel,
            )?;
        }
        let fixed = FixedSelection::admit(
            native_bindings.as_deref(),
            &product,
            code.supports_iteration(),
            previous.map(|base| &base.reload.fixed_bodies),
            cancel,
        )?;
        let slots = SlotPlan::new(program, previous, cancel)?;
        let wire_entry = program.entry;
        let entry =
            wire_entry.map(|id| slots.wire_to_stable[id.index()].expect("verified entry role"));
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
            program,
            iterations,
            groups,
            mut frames,
            layouts,
            layout_definitions,
            enum_storage,
            packed_enums,
            decoded,
            owners,
            vtable_abis,
            known_receivers,
            closures,
            park_liveness,
            self_tail_calls,
            ..
        } = parts;
        let fixed_bodies = fixed.finish();
        let mut interface_link =
            InterfaceLink::new(&program.modules, &vtable_abis, previous, &slots, cancel)?;
        let aggregates =
            AggregateContracts::link(&program, &layout_definitions, &enum_storage, cancel)?;
        let mut literals = previous
            .map(|base| base.image.literals.clone())
            .unwrap_or_default();
        let mut modules = link_modules(&program, layouts, &mut literals, &host, cancel)?;
        if let Some(base) = previous {
            aggregates.check_reload(&base.image.code.descriptors.aggregates, cancel)?;
        }
        let mut natives = AdmittedNatives::link(
            &program,
            providers,
            previous.map(|base| &base.reload.native_slots),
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
        let mut interfaces =
            interface_link.resolve(&program.modules, &natives.imports, previous, cancel)?;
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
        let count = program.functions.len();
        let mut edges = Vec::new();
        if matches!(&code, CodePreparation::Jit(config) if !config.enabled()) {
            edges
                .try_reserve_exact(count)
                .map_err(|_| LinkError::Allocation("lexical edges"))?;
            edges.resize_with(count, Vec::new);
        }
        let mut bodies = Vec::new();
        bodies
            .try_reserve_exact(count)
            .map_err(|_| LinkError::Allocation("prepared bodies"))?;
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
                    values: frames.remove(&FunctionRef::new(i)),
                    decoded: &decoded[i],
                    closure: closures[i].as_ref(),
                    parks,
                    roots: local_roots[i].take(),
                    native_roots: projected
                        .get(i)
                        .and_then(Option::as_ref)
                        .and_then(|body| body.ssa.local_roots.as_ref())
                        .map(|facts| facts.map.clone()),
                    tail_calls: &self_tail_calls[i],
                },
                BodyLink {
                    overflow,
                    symbols: &symbols,
                    slots: &slots,
                    children: edges.get_mut(i),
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
        let active_funcs = slots.active_slots(previous, image_id, &bodies, &named, cancel)?;
        code.specialize(
            &mut projected,
            &bodies,
            &slots,
            &active_funcs,
            &natives.dispatch,
            cancel,
        )?;
        interfaces.bind_native(&active_funcs, &mut projected, cancel)?;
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
            &interfaces,
            cancel,
        )?;
        let descriptors = Arc::new(Descriptors {
            image_id,
            lineage_id,
            epoch,
            aggregates,
            packed_enums,
            dto_schemas,
            collections,
        });
        let bodies = match compiled {
            CompiledCode::Bytecode => BodyTable::Vm(units::link(
                bodies,
                edges,
                Arc::clone(&descriptors),
                cancel,
            )?),
            _ => BodyTable::Native(bodies.into_boxed_slice()),
        };
        Ok(Self {
            base_image_id: previous.map(|base| base.image.image_id()),
            static_prefix: previous.map_or(0, |base| base.image.static_bindings().len()),
            image: Arc::new(ProgramImage {
                overflow,
                code: Arc::new(CodeLease {
                    descriptors,
                    storage: Storage::Root(Box::new(Dispatch {
                        bodies,
                        active_funcs,
                        compiled,
                        closure_tags,
                        templates,
                    })),
                }),
                retained,
                literals,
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
}

struct BodyFacts<'a> {
    wire: FunctionRef,
    iteration: Option<&'a Iteration>,
    groups: Option<&'a Groups>,
    values: Option<Box<Frame>>,
    native_roots: Option<Arc<LocalRoots>>,
    decoded: &'a [DecodedInstruction],
    closure: Option<&'a ClosureEntry>,
    parks: Box<[ParkLiveness]>,
    roots: Option<Arc<LocalRoots>>,
    tail_calls: &'a [SelfTailCall],
}

struct BodyLink<'a, 'module> {
    children: Option<&'a mut Vec<BodyIndex>>,
    overflow: OverflowPolicy,
    symbols: &'a Arc<ImageSymbols>,
    slots: &'a SlotPlan,
    named: &'a mut HashSet<FunctionRef>,
    statics: &'a StaticSlots,
    module: &'a CompactModule,
    linked: &'a mut LinkModule,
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
    pub(super) values: Option<Box<Frame>>,
    pub(super) local_refs: usize,
    pub(super) local_roots: Option<Arc<LocalRoots>>,
    pub(super) local_scalars: usize,
    /// Physical reference and scalar spans, including outgoing storage.
    /// Each is the sum of a verified local count and a u16 outgoing count.
    pub(super) bank_extents: [usize; 2],
    /// Full admitted VM size, including any component homes and staging.
    pub(super) vm_extents: [usize; 2],
    pub(super) ref_param_count: usize,
    pub(super) scalar_param_count: usize,
    pub(crate) boundary: Option<Box<Boundary>>,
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
    structural_debug: Box<[(u32, Ty)]>,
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
        mut link: BodyLink<'_, '_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let wire = facts.wire;
        let local_roots = facts.roots.take();
        let closure = facts.closure;
        let entry_pc = closure.map_or(0, |entry| entry.entry_pc());
        let mut aggregate_sites = Vec::new();
        let mut numeric_sites = Vec::new();
        let mut hash_plans = Vec::new();
        let mut structural_debug = BTreeMap::new();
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
                Operands::CallDirect { target, .. } if instruction.opcode == Opcode::CallHelper => {
                    link.child(BodyIndex::new(target))?;
                }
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
                    link.child(BodyIndex::new(target))?;
                }
                Operands::MakeClosure { target, .. } => {
                    let wire = FunctionRef::new(target as usize);
                    let target = link.slots.target(wire);
                    match target {
                        ClosureTarget::Named(_) => {
                            link.named.insert(wire);
                        }
                        ClosureTarget::Exact(child) => link.child(child)?,
                    }
                    *last = Extension(*last)
                        .replace_function_target(
                            target.encode().ok_or(LinkError::FunctionSlotLimit)?,
                        )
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
                    let slot = link.statics.slot(descriptor);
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
                    *last = CompactOp(host_fields.link(field, &link.linked.host));
                }
                Operands::Abc { b, c, .. }
                    if instruction.opcode == Opcode::FormatBuiltin
                        && BuiltinFormat::decode(c) == Some(BuiltinFormat::StructuralDebug) =>
                {
                    structural_debug
                        .entry(b)
                        .or_insert_with(|| body.refs[b as usize].semantic_type().clone());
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
                        _ => link.linked.aggregates.site(operands),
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
        let values = facts.values.take();
        let decoded = facts.decoded;
        let native_roots = facts.native_roots.take();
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
        let boundary = groups
            .map(|groups| {
                Boundary::prepare(
                    groups,
                    &body,
                    decoded,
                    &frame,
                    &projection,
                    native_roots,
                    cancel,
                )
            })
            .transpose()?;
        let mut debug_local_types = Vec::with_capacity(body.debug.locals.len());
        for local in &mut body.debug.locals {
            poll(cancel)?;
            let bank = match local.bank {
                SlotBank::Ref => &body.refs,
                SlotBank::Scalar => &body.scalars,
            };
            debug_local_types.push(match &bank[usize::from(local.slot)] {
                SlotType::Value(ty) => Some(WatchType { ty: ty.clone() }),
                SlotType::Cell(_) => None,
            });
        }

        let bank_extents = [
            body.refs.len() + usize::from(body.max_out_refs),
            frame.extent(),
        ];
        let prepared = Self {
            vm_extents: values.as_ref().map_or(bank_extents, |map| map.extent),
            values,
            local_refs: body.refs.len(),
            local_roots,
            local_scalars: frame.locals(),
            bank_extents,
            ref_param_count: frame.ref_params,
            scalar_param_count: frame.scalar_params,
            boundary,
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
            is_async: body.role == BodyRole::Resume,
            overflow: link.overflow,
            projection,
            aggregate_sites: aggregate_sites.into_boxed_slice(),
            numeric_sites: numeric_sites.into_boxed_slice(),
            hash_plans: hash_plans.into_boxed_slice(),
            structural_debug: structural_debug.into_iter().collect(),
            storage_sites,
            closure_sites: closure_sites.into_boxed_slice(),
            interface_calls,
            interface_views: interface_views.into_boxed_slice(),
            constants: link.linked.constants.clone(),

            debug_locals: body.debug.locals.into_boxed_slice(),
            debug_local_types: debug_local_types.into_boxed_slice(),

            host_fields: host_fields.finish(),
        };
        Ok(prepared)
    }

    /// Allocation provenance belongs to the executing body, even after reload.
    pub(super) fn epoch(&self) -> u64 {
        self.symbols.version.image.epoch
    }

    pub(super) fn debug_operand(&self, source: u32) -> &Ty {
        let index = self
            .structural_debug
            .binary_search_by_key(&source, |(slot, _)| *slot)
            .expect("checked structural Debug input");
        &self.structural_debug[index].1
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

struct LinkModule {
    constants: Arc<Constants>,
    aggregates: ModuleAggregates,
    host: ModuleHostFields,
}

fn link_modules(
    product: &CompactProgram,
    layouts: Vec<ModuleLayout>,
    literals: &mut StringLiteralPool,
    host: &HostInstallation,
    cancel: &CancellationToken,
) -> Result<Vec<LinkModule>, LinkError> {
    let mut modules = Vec::with_capacity(product.modules.len());
    // Constant rows in this immutable product can share one wire dictionary value.
    let mut inputs = HashMap::new();
    for (module, layout) in product.modules.iter().zip(layouts) {
        poll(cancel)?;

        modules.push(LinkModule {
            constants: Constants::link(
                modules.len() as u32,
                module,
                literals,
                &mut inputs,
                cancel,
            )?,
            aggregates: layout.into(),
            host: ModuleHostFields::new(module, host.bindings(), cancel)?,
        });
    }
    Ok(modules)
}

fn poll(cancel: &CancellationToken) -> Result<(), LinkError> {
    cancel.check().map_err(|_| LinkError::Cancelled)
}
