//! Private linking of verified KBC2 bodies into immutable execution images.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    mem,
    sync::{Arc, OnceLock, atomic::AtomicU64},
};

#[cfg(test)]
use std::sync::Weak;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError},
};
use kagari_bytecode::{
    patch::Error as PatchError,
    program::{CompactFunction, CompactModule, CompactProgram, DebugLocal, contract::BodyRole},
    verify::{
        ClosureEntry, ParkLiveness, SelfTailCall, VerifiedCompactProgram, VerifyError,
        frame::Frame, groups::Groups, iteration::Iteration, layout::ModuleLayout,
        positions::InstructionStarts,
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
    ids::FunctionRef,
    layout::storage::StorageLayouts,
    numeric_exec::payload::operation::ScalarOperation,
    roots::LocalRoots,
    statics::{StaticContract, StaticDescriptor},
};
use kagari_types::{arithmetic::OverflowPolicy, callable::Signature, ty::Ty};
use rpds::VectorSync;
use thiserror::Error;

use self::{
    aggregate::{AggregateContracts, AggregateSite, ModuleAggregates, TupleSites},
    boundary::Boundary,
    closure_tags::{ClosureTags, Tag},
    compiled::{CodePreparation, CompiledCode, NativeLink},
    constants::{Constants, ModuleConstants},
    control::{Projection, StorageSite, StorageSites},
    entry::{CollectionBindings, EntryLink},
    fixed::FixedSelection,
    frame::FrameLayout,
    hashing::HashPlan,
    host::{BodyHostFields, HostFields, HostInstallation, ModuleHostFields},
    interfaces::{
        InterfaceCall, InterfaceLink, InterfaceSlots, InterfaceTables, InterfaceTarget, ViewId,
    },
    machine::{Addresses, BodyAddress},
    native::{AdmittedNatives, NativeDispatch, NativeProviders, NativeSlots, NativeTargets},
    reload::{Catalog, descriptions::Labels},
    slots::BindingPages,
    statics::StaticSlots,
    symbols::{ImageSymbols, MethodSymbols},
    units::Unit,
};
use super::{
    compact::jit::{
        JitPreparationConfig, JitPreparationError,
        tier::{Changes, MachineCode},
    },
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
pub(crate) mod entry;
mod fixed;
mod frame;
pub(super) mod hashing;
mod host;
pub(super) mod interfaces;
mod machine;
mod native;
pub(super) mod numeric;
pub(super) mod patch;
mod preparation;
pub(crate) mod reflection;
mod reload;
mod selection;
mod slots;
mod statics;
pub(super) mod symbols;
pub(crate) mod units;

#[cfg(test)]
pub(super) mod tests;

static NEXT_IMAGE_ID: AtomicU64 = AtomicU64::new(1);

/// A verified product could not be linked to an execution image.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkError {
    #[error("compact linking cancelled")]
    Cancelled,

    #[error("could not index the installed patch contracts: {0}")]
    PatchDirectory(Box<PatchError>),

    #[error(transparent)]
    Jit(JitPreparationError),

    #[error("cannot prepare a bytecode-only update for an AOT-required entry")]
    RequiredAotUpdate,

    #[error("a static AOT installation does not accept script updates")]
    StaticAotUpdate,

    #[error("cannot establish compact declaration correspondence: {0}")]
    ReloadIdentity(DefinitionReferenceError),

    #[error("reload changed the installed library implementation of {0:?}")]
    FixedImplementation(DefinitionId),

    #[error("compact image identity or epoch space exhausted")]
    IdentityExhausted,

    #[error("compact function address does not fit its target representation")]
    FunctionSlotLimit,

    #[error("unable to allocate compact {0}")]
    Allocation(&'static str),

    #[error("could not prepare Compact local roots: {0}")]
    RootPreparation(VerifyError),

    #[error("compact static slot limit exceeded")]
    StaticSlotLimit,

    #[error("the installation lacks a usable patch contract")]
    MissingReloadContract,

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

/// Address qualified by its lease. VM roots index named slots. Exact
/// units and native projections index their defining body table.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClosureTarget {
    Named(FunctionRef),
    Exact(BodyIndex),
}

impl ClosureTarget {
    pub(super) fn decode(record: PreparedInstruction) -> Self {
        if record.is_exact_closure() {
            Self::Exact(BodyIndex(record.script_target()))
        } else {
            Self::Named(FunctionRef::new(record.script_target() as usize))
        }
    }

    fn bind(self, record: &mut PreparedInstruction) {
        match self {
            Self::Named(slot) => record.relocate_closure(slot.index() as u32, false),
            Self::Exact(body) => record.relocate_closure(body.index(), true),
        }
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
    pub(super) storage_layouts: StorageLayouts,
    pub(super) dto_schemas: Arc<DtoSchemas>,
    pub(super) collections: Arc<CollectionBindings>,
}

/// A definition has the same identity through every adoption of its unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct BodyId {
    pub(crate) image: u64,
    pub(crate) local: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct BodyRef {
    pub(crate) unit: Arc<Unit>,
    // Index into this immutable SCC, never a wire or dispatch ordinal.
    member: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct Selection {
    pub(crate) body: BodyRef,
    pub(crate) descriptors: Arc<Descriptors>,
}

/// An admitted frame borrows either the turn's binding or a saved selection.
#[derive(Clone, Copy)]
pub(crate) struct Resolved<'a> {
    pub(crate) body: &'a BodyRef,
    pub(crate) descriptors: &'a Arc<Descriptors>,
}

#[derive(Debug)]
pub(crate) struct ProgramImage {
    pub(crate) descriptors: Arc<Descriptors>,
    addresses: Addresses,
    active_funcs: BindingPages,
    closure_tags: Option<ClosureTags>,
    pub(super) overflow: OverflowPolicy,
    pub(super) literals: StringLiteralPool,
    interfaces: InterfaceTables,
    statics: VectorSync<StaticDescriptor<Selection>>,
    host: HostInstallation,
    natives: NativeDispatch,
    entry: Option<FunctionRef>,
}

#[derive(Debug, Clone)]
struct ActiveSlot {
    labels: Option<Arc<Labels>>,
    target: BodyRef,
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

/// The interpreter image and execution backend are adopted together.
#[derive(Debug)]
pub(super) struct Revision {
    pub(super) code: ProgramImage,
    pub(super) compiled: CompiledCode,
}

impl Revision {
    fn shared(self) -> Arc<Self> {
        let revision = Arc::new(self);
        if let Some(cache) = revision.compiled.backend() {
            cache.bind(Arc::downgrade(&revision));
        }
        revision
    }

    pub(super) fn image_id(&self) -> u64 {
        self.code.image_id()
    }

    pub(super) fn epoch(&self) -> u64 {
        self.code.epoch()
    }

    #[cfg(test)]
    pub(super) fn body_index(&self, slot: FunctionRef) -> Option<BodyIndex> {
        self.code.direct_target(slot).map(|(index, _)| index)
    }

    pub(super) fn function(&self, slot: FunctionRef) -> Option<&PreparedFunc> {
        self.code.function(slot)
    }

    pub(super) fn interface_method(
        &self,
        application: u32,
        source: ViewId,
        call: InterfaceCall,
    ) -> Option<InterfaceTarget> {
        self.code.interfaces.method(application, source, call)
    }

    pub(super) fn interface_view(
        &self,
        application: u32,
        source: ViewId,
        target: ViewId,
    ) -> Option<u32> {
        self.code
            .interfaces
            .select_view(application, source, target)
    }

    pub(super) fn static_count(&self) -> usize {
        self.code.statics.len()
    }

    pub(super) fn static_contract(&self, slot: usize) -> &StaticContract {
        &self.code.statics[slot].contract
    }

    pub(super) fn static_recipe(&self, slot: usize) -> &Selection {
        &self.code.statics[slot].initializer
    }

    /// Installation to use when creating the actor-local Host store. A reload
    /// preserves this installation, so existing actors keep their stores.
    pub(super) fn host_bindings(&self) -> Option<&HostBindings> {
        self.code.host.bindings()
    }

    pub(super) fn native_call(&self, slot: u32) -> &PreparedNativeCall {
        self.code.natives.get(slot)
    }

    #[cfg(test)]
    pub(super) fn named_slot_count(&self) -> usize {
        self.code.active_funcs.len()
    }

    pub(super) fn entry(&self) -> Option<FunctionRef> {
        self.code.entry
    }
}

/// Immutable installation indexes. Actors keep only execution inputs.
#[derive(Debug)]
pub(super) struct LineageReloadState {
    root: ModuleIdentity,
    catalog: Catalog,
    iterations: Arc<HashMap<FunctionRef, FunctionRef>>,
    static_slots: StaticSlots,
    interface_slots: InterfaceSlots,
    native_slots: NativeSlots,
    native_bindings: Option<Arc<NativeBindings>>,
    jit: JitPreparationConfig,
}

/// Capture the executable revision and the matching verifier inputs together.
#[derive(Debug, Clone)]
pub(super) struct Published {
    pub(super) revision: Arc<Revision>,
    reload: Arc<LineageReloadState>,
}

/// Single-use successor. No published root retains its predecessor.
#[derive(Debug)]
pub(crate) struct Draft {
    pub(crate) base_image_id: u64,
    pub(crate) next: Published,
    pub(crate) changes: Option<Changes>,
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

impl Published {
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
        Self::install(
            product,
            HostInstallation::new(bindings.host),
            bindings.native,
            CodePreparation::Jit(jit),
            cancel,
        )
    }

    fn install(
        product: VerifiedCompactProgram,
        host: HostInstallation,
        native_bindings: Option<Arc<NativeBindings>>,
        code: CodePreparation<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        poll(cancel)?;
        let program = product.program();
        let overflow = program.overflow;
        let root = program.modules[program.root.index()].identity.clone();
        let dto_schemas = match &native_bindings {
            Some(bindings) => bindings.dtos.admit(&program.modules, cancel)?,
            None => DtoSchemas::default(),
        };
        let (static_slots, statics) = StaticSlots::link(program, None, cancel)?;
        let fixed = FixedSelection::admit(
            native_bindings.as_deref(),
            &product,
            code.supports_iteration(),
            cancel,
        )?;
        let wire_entry = program.entry;
        let providers = NativeProviders::link(program, native_bindings.as_deref(), cancel)?;
        let mut named = HashSet::new();
        let (mut parts, (slots, projection)) =
            code.bind(product, &providers, &fixed, &named, cancel)?;
        let entry =
            wire_entry.map(|id| slots.wire_to_stable[id.index()].expect("verified entry role"));
        let labels = Labels::collect(&mut parts.program, cancel)?;
        let iterations = Arc::new(fixed.installed(&slots.wire_to_stable));
        let mut interface_link = InterfaceLink::new(
            &parts.program.modules,
            &parts.vtable_abis,
            &slots.wire_to_stable,
            cancel,
        )?;
        let aggregates = AggregateContracts::link(
            &parts.program,
            &parts.layout_definitions,
            &parts.enum_storage,
            cancel,
        )?;
        let literals = StringLiteralPool::default();
        let modules = link_modules(
            &parts.program,
            mem::take(&mut parts.layouts),
            &literals,
            matches!(code, CodePreparation::Aot(Some(_))),
            &host,
            cancel,
        )?;
        let mut natives = AdmittedNatives::link(
            &parts.program,
            providers,
            &NativeTargets::new(
                &parts.program,
                &slots.wire_to_stable,
                &interface_link,
                &aggregates,
                &parts.storage_layouts,
                cancel,
            )?,
            cancel,
        )?;
        let interfaces = interface_link.resolve(&natives.imports, cancel)?;

        let prepared = preparation::Batch {
            slots: &slots.wire_to_stable,
            named: &mut named,
            statics: &static_slots,
            interfaces: &mut interface_link,
            modules,
            natives: &mut natives,
            projection,
        }
        .prepare(&mut parts, 0, cancel)?;
        let preparation::Prepared {
            image_id,
            mut bodies,
            edges,
            mut projected,
        } = prepared;
        // Still in original wire order, before publication or body selection.
        // Independently prepared patches never inherit an old body's grant.
        for (wire, records) in parts.editable_homes {
            let body = &mut bodies[wire.index()];
            for &index in &records {
                poll(cancel)?;
                let local = &body.debug_locals[index];
                let flattened = local.bank == SlotBank::Ref
                    && body
                        .values
                        .as_ref()
                        .is_some_and(|map| map.home(usize::from(local.slot)).is_some());
                body.debug_local_types[index].editable = local.mutable && !flattened;
            }
        }
        let storage_layouts = parts.storage_layouts;
        let known_receivers = parts.known_receivers;
        let closure_tags = ClosureTags::link(None, &projected, &mut bodies, cancel)?;
        let mut addresses = Addresses::default();
        addresses.assign(code.native(), &mut bodies, &mut projected, cancel)?;
        let leaves = code.initial_leaves(&projected, &slots.wire_to_stable, &interfaces, cancel)?;
        let interface_slots = interface_link.finish();

        poll(cancel)?;
        let lineage_id = image_id;
        let collections = EntryLink {
            lineage_id,
            slots: &slots,
            bodies: &bodies,
            exports: slots.catalog.exports(),
        }
        .collections(&dto_schemas, cancel)?;
        control::select_calls(&mut bodies, &known_receivers, &interfaces, cancel)?;
        let descriptors = Arc::new(Descriptors {
            image_id,
            lineage_id,
            epoch: 0,
            aggregates,
            storage_layouts,
            dto_schemas: Arc::new(dto_schemas),
            collections: Arc::new(collections),
        });
        let owners = units::link(bodies, edges, descriptors.image_id, cancel)?;
        #[cfg(test)]
        natives
            .dispatch
            .bind_helpers(None, &owners, &mut addresses, cancel)?;
        let active_funcs = slots.bind(&owners, image_id, &named, labels, cancel)?;
        addresses.insert(
            &owners,
            &slots.wire_to_stable,
            &statics,
            &mut projected,
            cancel,
        )?;
        natives.dispatch.specialize(
            &mut projected,
            &owners,
            &slots.wire_to_stable,
            |slot| leaves.as_ref().is_none_or(|needed| needed[slot.index()]),
            &descriptors.storage_layouts,
            cancel,
        )?;
        let jit = match &code {
            CodePreparation::Jit(config) => (*config).clone(),
            CodePreparation::Aot(_) => JitPreparationConfig::default(),
        };
        let statics = statics::install(None, statics, &owners, &descriptors, cancel)?;
        let image = ProgramImage {
            descriptors,
            addresses,
            active_funcs,
            closure_tags,
            overflow,
            literals,
            interfaces,
            statics,
            host,
            natives: natives.dispatch,
            entry,
        };
        let (compiled, _) = code.prepare(
            projected,
            NativeLink {
                id: image_id,
                units: &owners,
                slots: &slots.wire_to_stable,
                entry: wire_entry,
                image: &image,
                changes: None,
                base: None,
            },
            cancel,
        )?;
        Ok(Self {
            revision: Revision {
                compiled,
                code: image,
            }
            .shared(),
            reload: Arc::new(LineageReloadState {
                root,
                iterations,
                catalog: slots.catalog,
                static_slots,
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
}

type WireSlots = [Option<FunctionRef>];

struct SlotPlan {
    catalog: Catalog,
    wire_to_stable: Vec<Option<FunctionRef>>,
    stable_to_body: Vec<BodyIndex>,
}

/// Storage for one exact pre-step interval. Cell editability concerns only
/// the payload; neither variant grants live access or retention by itself.
#[derive(Debug)]
pub(super) struct WatchType {
    pub(super) storage: SlotType,
    pub(super) editable: bool,
}

struct BodyFacts<'a> {
    wire: FunctionRef,
    iteration: Option<&'a Iteration>,
    groups: Option<&'a Groups>,
    values: Option<Box<Frame>>,
    native_roots: Option<Arc<LocalRoots>>,
    starts: InstructionStarts,
    decoded: &'a [DecodedInstruction],
    closure: Option<&'a ClosureEntry>,
    parks: Box<[ParkLiveness]>,
    roots: Option<Arc<LocalRoots>>,
    tail_calls: &'a [SelfTailCall],
}

struct BodyLink<'a> {
    children: &'a mut Vec<BodyIndex>,
    overflow: OverflowPolicy,
    symbols: &'a Arc<ImageSymbols>,
    slots: &'a WireSlots,
    named: &'a mut HashSet<FunctionRef>,
    statics: &'a StaticSlots,
    module: &'a CompactModule,
    linked: &'a mut LinkModule,
    storage_layouts: &'a StorageLayouts,
    owner: usize,
    interfaces: &'a mut InterfaceLink,
    natives: &'a mut AdmittedNatives,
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
    address: BodyAddress,
    pub(crate) aot: OnceLock<Box<MachineCode>>,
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
    /// Pin the dispatch identity while the defining unit is reachable.
    closure_tag: Option<Box<Tag>>,
    pub(super) signature: Signature,
    pub(super) symbols: Arc<MethodSymbols>,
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
    debug_local_types: Box<[WatchType]>,
    host_fields: HostFields,
}

impl PreparedFunc {
    fn link(
        mut body: CompactFunction,
        mut facts: BodyFacts<'_>,
        mut link: BodyLink<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let wire = facts.wire;
        let closure = facts.closure;
        let entry_pc = closure.map_or(0, |entry| entry.entry_pc());
        let mut aggregate_sites = Vec::new();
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
            // Module operands use the last word, including ABx static
            // accesses. Script addresses bind in the prepared record.
            let last = &mut body.words[instruction.next_pc - 1];
            match instruction.operands {
                Operands::CallNative { import, .. } => {
                    let slot = link.natives.direct_call(link.owner, link.module, import);
                    *last = Extension(*last)
                        .replace_function_target(slot)
                        .ok_or(LinkError::NativeSlotLimit)?;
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
                        link.storage_layouts.array(element)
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
                    *last = CompactOp(link.interfaces.table(link.owner, table));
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
                        // Counted constructors and pulls use scalar lanes, not
                        // linked aggregate sites or relocated field selectors.
                        Operands::Construct { .. } | Operands::AggregateRead { .. }
                            if facts
                                .iteration
                                .and_then(|plan| plan.action(ordinal))
                                .is_some() =>
                        {
                            None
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
        let decoded = facts.decoded;
        let native_roots = facts.native_roots.take();
        let frame = FrameLayout::new(&body, &facts);
        let storage_sites = storage.finish();
        let (projection, numeric_sites, constants, local_roots, values) = Projection::link(
            &body,
            facts,
            &frame,
            &aggregate_sites,
            &storage_sites,
            &mut link,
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
        let mut debug_local_types = Vec::new();
        debug_local_types
            .try_reserve_exact(body.debug.locals.len())
            .map_err(|_| LinkError::Allocation("watch descriptors"))?;
        for local in &body.debug.locals {
            poll(cancel)?;
            let bank = match local.bank {
                SlotBank::Ref => &body.refs,
                SlotBank::Scalar => &body.scalars,
            };
            debug_local_types.push(WatchType {
                storage: bank[usize::from(local.slot)].clone(),
                editable: false,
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
            closure_tag: None,
            address: BodyAddress::Vm(BodyIndex::from_wire(wire)),
            aot: OnceLock::new(),
            closure_captures: closure.map(|entry| {
                let (refs, scalars) = entry.capture_counts();
                [refs, scalars]
            }),
            signature: body.signature,
            symbols: MethodSymbols::new(
                body.identity,
                link.symbols,
                wire.index(),
                body.debug.origins,
                cancel,
            )?,
            entry_pc: projection.start(entry_pc),
            is_async: body.role == BodyRole::Resume,
            overflow: link.overflow,
            projection,
            aggregate_sites: aggregate_sites.into_boxed_slice(),
            numeric_sites,
            hash_plans: hash_plans.into_boxed_slice(),
            structural_debug: structural_debug.into_iter().collect(),
            storage_sites,
            closure_sites: closure_sites.into_boxed_slice(),
            interface_calls,
            interface_views: interface_views.into_boxed_slice(),
            constants,

            debug_locals: body.debug.locals.into_boxed_slice(),
            debug_local_types: debug_local_types.into_boxed_slice(),

            host_fields: host_fields.finish(),
        };
        Ok(prepared)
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

    /// Exact storage and static authority of the corresponding Watch record.
    pub(super) fn debug_local_type(&self, index: usize) -> &WatchType {
        &self.debug_local_types[index]
    }

    /// Operand of a prepared scalar Host field instruction, not a wire descriptor.
    pub(super) fn host_field(&self, index: u32) -> &BoundHostField {
        self.host_fields.get(index)
    }
}

struct LinkModule {
    constants: ModuleConstants,
    aggregates: ModuleAggregates,
    host: ModuleHostFields,
}

fn link_modules(
    product: &CompactProgram,
    layouts: Vec<ModuleLayout>,
    literals: &StringLiteralPool,
    mounted: bool,
    host: &HostInstallation,
    cancel: &CancellationToken,
) -> Result<Vec<LinkModule>, LinkError> {
    let mut modules = Vec::with_capacity(product.modules.len());
    // Constant rows in this immutable product can share one wire dictionary value.
    let mut inputs = HashMap::new();
    for (module, layout) in product.modules.iter().zip(layouts) {
        poll(cancel)?;

        modules.push(LinkModule {
            constants: ModuleConstants::link(
                mounted.then_some(modules.len() as u32),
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
