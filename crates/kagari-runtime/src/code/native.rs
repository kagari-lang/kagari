//! Cold admission and relocation for ordinary calls; runtime indexes only the current table.

mod storage;

use std::{
    collections::{HashMap, HashSet},
    iter,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId,
        references::DefinitionReferenceError,
    },
};
use kagari_bytecode::{
    program::CompactProgram,
    program::ModuleRef,
    word::{DecodedInstruction, MAX_INDEX24, Operands},
};
use kagari_exec::{
    abi::representation::SlotBank,
    declarations::{
        NativeDeclaration, callable::CallableImplementation, schema::future_shape_valid,
    },
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTableApplication, PublicItem, named::NamedContract,
    },
    ids::FunctionRef,
    native_import::{
        NativeImport,
        callables::{NativeCallableApplication, NativeCallableOrigin},
        foundation::FoundationNative,
    },
    updates::NativeWitness,
};
use kagari_types::{
    language::binding::future_declaration, range::RangeKind, scalar::BuiltinType, ty::TyKind,
};

use crate::{
    native::{
        binding::{
            NativeBindings, NativeInvoker, NativeLinkFault, PreparedNativeCall,
            PreparedNativeResult, PreparedRefResult, ResultEncoding, storage::ManagedStorage,
        },
        task::valid_task_storage,
    },
    task::scope::TASK_MODULE,
};

use super::{
    BodyIndex, ClosureTarget, LinkError, NativeMemberEntry, ProgramImage, SlotPlan,
    aggregate::AggregateContracts,
    interfaces::{InterfaceLink, InterfaceTarget},
    poll,
    reload::{Projection, ReloadPlan},
};

#[derive(Debug, Default)]
pub(super) struct NativeSlots {
    by_witness: HashMap<NativeWitness, u32>,
    retained_members: HashSet<u32>,
    len: usize,
}

impl NativeSlots {
    pub(super) fn witnesses(&self) -> impl Iterator<Item = &NativeWitness> {
        self.by_witness.keys()
    }

    pub(in crate::code) fn retained_member(
        &self,
        importer: &ModuleIdentity,
        instance: &ConcreteFunctionIdentity,
    ) -> Option<u32> {
        let mut matches = self.by_witness.iter().filter_map(|(witness, &slot)| {
            (witness.importer == *importer && witness.import.instance == *instance).then_some(slot)
        });
        let slot = matches.next()?;
        (matches.next().is_none() && self.retained_members.contains(&slot)).then_some(slot)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum NativeAdmission {
    Ordinary(u32),
    RangeBound(RangeKind),
    Unavailable(NativeLinkFault),
}

#[derive(Debug)]
pub(super) struct NativeDispatch {
    calls: Box<[Option<PreparedNativeCall>]>,
    storage: ManagedStorage,
}

impl NativeDispatch {
    pub(crate) fn get(&self, slot: u32) -> &PreparedNativeCall {
        self.calls[slot as usize]
            .as_ref()
            .expect("published coverage for the exact native call site")
    }
}

impl ProgramImage {
    pub(crate) fn check_native_member(
        &self,
        entry: NativeMemberEntry,
    ) -> Option<&PreparedNativeCall> {
        if entry.lineage != self.code.lineage_id() {
            return None;
        }
        self.natives.calls.get(entry.slot as usize)?.as_ref()
    }
}

pub(super) struct AdmittedNatives {
    pub(super) imports: Vec<Box<[NativeAdmission]>>,
    pub(super) slots: NativeSlots,
    pub(super) dispatch: NativeDispatch,
}

/// Match storage before laying out script values. Preparing call adapters
/// later consumes the same storage, including for types with no current call.
pub(super) struct NativeProviders<'a> {
    bindings: Option<&'a NativeBindings>,
    storage: ManagedStorage,
}

impl<'a> NativeProviders<'a> {
    pub(super) fn link(
        program: &CompactProgram,
        bindings: Option<&'a NativeBindings>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let storage = storage::link(program, bindings.map(NativeBindings::storage), cancel)?;
        Ok(Self { bindings, storage })
    }

    pub(super) fn check_reload(
        &self,
        previous: &ManagedStorage,
        plan: &ReloadPlan,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        storage::check_reload(previous, &self.storage, plan, cancel)
    }

    pub(super) fn has_buffer(&self) -> bool {
        self.storage.has_buffer()
    }
}

impl AdmittedNatives {
    /// A verified module may carry metadata-only applications. Only linked
    /// ones contribute coverage, and every executable site must resolve before
    /// a body is relocated (whether reachable or not).
    pub(super) fn require_calls(
        &mut self,
        program: &CompactProgram,
        owners: &[ModuleRef],
        decoded: &[Vec<DecodedInstruction>],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        for (&owner, instructions) in owners.iter().zip(decoded) {
            let owner = owner.index();
            for op in instructions.iter() {
                poll(cancel)?;
                let Operands::CallNative { import, .. } = op.operands else {
                    continue;
                };
                let id = &program.modules[owner].native_imports[import as usize]
                    .instance
                    .declaration;
                match self.imports[owner][import as usize] {
                    NativeAdmission::Unavailable(source) => {
                        return Err(LinkError::NativeImport {
                            declaration: id.clone(),
                            source,
                        });
                    }
                    NativeAdmission::Ordinary(slot)
                        if id.kind() == Some(DefinitionKind::Method) =>
                    {
                        // The independently verified body summary retains this exact
                        // importer-owned witness even if a successor removes the site.
                        self.slots.retained_members.insert(slot);
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    pub(super) fn link(
        program: &CompactProgram,
        providers: NativeProviders<'_>,
        previous: Option<&NativeSlots>,
        plan: &ReloadPlan,
        targets: &NativeTargets<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let NativeProviders { bindings, storage } = providers;
        let mut pending = Vec::new();
        for (_, import) in imports(program) {
            poll(cancel)?;
            pending.push(targets.prepare(bindings, &storage, import, cancel)?);
        }
        reject_unavailable(&mut pending, cancel)?;
        Self::relocate(program, pending, storage, previous, plan, cancel)
    }

    fn relocate(
        program: &CompactProgram,
        pending: Vec<PendingImport>,
        storage: ManagedStorage,
        previous: Option<&NativeSlots>,
        plan: &ReloadPlan,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut inherited = HashMap::new();
        let mut slots = NativeSlots::default();
        if let Some(previous) = previous {
            slots.len = previous.len;
            slots
                .retained_members
                .clone_from(&previous.retained_members);
            for (witness, &slot) in &previous.by_witness {
                poll(cancel)?;
                if inherited
                    .insert(normalize(witness, &plan.previous, cancel)?, slot)
                    .is_some()
                {
                    return Err(DefinitionReferenceError::InvalidContract.into());
                }
            }
        }
        // A rejected import neither allocates a new slot nor contributes a
        // witness. Retained-demand admission rejects reachable inherited holes.
        let mut seen = HashSet::new();
        let mut admissions = Vec::with_capacity(pending.len());
        for ((importer, import), entry) in imports(program).zip(&pending) {
            poll(cancel)?;
            let slot = match entry {
                PendingImport::Fixed(admission) => {
                    admissions.push(*admission);
                    continue;
                }
                PendingImport::Ordinary(_) => {
                    let witness = NativeWitness::new(importer, import.clone());
                    let key = normalize(&witness, &plan.candidate, cancel)?;
                    let slot = if let Some(&slot) = inherited.get(&key) {
                        slot
                    } else {
                        if slots.len > MAX_INDEX24 as usize {
                            return Err(LinkError::NativeSlotLimit);
                        }
                        let slot = slots.len as u32;
                        slots.len += 1;
                        slot
                    };
                    if !seen.insert(key) {
                        return Err(DefinitionReferenceError::InvalidContract.into());
                    }
                    slots.by_witness.insert(witness, slot);
                    slot
                }
            };
            admissions.push(NativeAdmission::Ordinary(slot));
        }
        let mut dispatch = Vec::new();
        dispatch.resize_with(slots.len, || None);
        for (((_, import), entry), &admission) in imports(program).zip(pending).zip(&admissions) {
            poll(cancel)?;
            if let (PendingImport::Ordinary(call), NativeAdmission::Ordinary(slot)) =
                (entry, admission)
            {
                dispatch[slot as usize] = Some(call.relocate(import, &admissions, cancel)?);
            }
        }
        let mut admissions = admissions.into_iter();
        let imports = program
            .modules
            .iter()
            .map(|module| {
                admissions
                    .by_ref()
                    .take(module.native_imports.len())
                    .collect()
            })
            .collect();
        Ok(Self {
            imports,
            slots,
            dispatch: NativeDispatch {
                calls: dispatch.into_boxed_slice(),
                storage,
            },
        })
    }
}

fn imports(program: &CompactProgram) -> impl Iterator<Item = (&ModuleIdentity, &NativeImport)> {
    program.modules.iter().flat_map(|module| {
        module
            .native_imports
            .iter()
            .map(|import| (&module.identity, import))
    })
}

type OwnerImports<'a> = HashMap<&'a ConcreteFunctionIdentity, (usize, &'a NativeImport)>;

fn owner_imports<'a>(
    records: impl Iterator<Item = (&'a ModuleIdentity, &'a NativeImport)>,
    cancel: &CancellationToken,
) -> Result<OwnerImports<'a>, LinkError> {
    let mut owned = HashMap::new();
    for (index, (owner, import)) in records.enumerate() {
        poll(cancel)?;
        if import.instance.module() == owner
            && owned.insert(&import.instance, (index, import)).is_some()
        {
            return Err(DefinitionReferenceError::InvalidContract.into());
        }
    }
    Ok(owned)
}

pub(super) struct NativeTargets<'a> {
    functions: &'a SlotPlan,
    aggregates: &'a AggregateContracts,
    declarations: HashMap<&'a DefinitionId, &'a NativeDeclaration>,
    exact: HashMap<&'a ConcreteFunctionIdentity, BodyIndex>,
    tables: HashMap<&'a InterfaceTableApplication, u32>,
    native: OwnerImports<'a>,
    task_storage: bool,
}

impl<'a> NativeTargets<'a> {
    pub(super) fn new(
        program: &'a CompactProgram,
        functions: &'a SlotPlan,
        interfaces: &InterfaceLink<'_>,
        aggregates: &'a AggregateContracts,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut sources = HashMap::new();
        let mut authored = HashMap::new();
        let mut tables = HashMap::new();
        let mut task_storage = false;
        let mut future_storage = false;
        let future = future_declaration();
        for module in &program.modules {
            poll(cancel)?;
            if module.identity == *TASK_MODULE {
                task_storage = valid_task_storage(module);
            } else if &module.identity == future.module() {
                for item in &module.contract.public_items {
                    poll(cancel)?;
                    if matches!(item, PublicItem::Type(ty) if future_shape_valid(&future, ty)) {
                        future_storage = true;
                        break;
                    }
                }
            }
            for record in &module.contract.named_declarations {
                poll(cancel)?;
                if let NamedContract::Function(function) = &record.contract
                    && matches!(function.implementation, CallableImplementation::Native(_))
                {
                    sources.insert(&record.declaration, &record.declaration);
                }
            }
            // Verified default origins connect an exact placement to its
            // authored declaration. The installation still authenticates that
            // declaration; a placement or binding ID alone grants no authority.
            for item in &module.contract.public_items {
                poll(cancel)?;
                if let PublicItem::InterfaceTable(table) = item {
                    for origin in &table.method_origins {
                        poll(cancel)?;
                        if sources
                            .insert(&origin.placement, &origin.authored)
                            .is_some()
                        {
                            return Err(DefinitionReferenceError::InvalidContract.into());
                        }
                    }
                }
            }
            for native in &module.contract.native_declarations {
                poll(cancel)?;
                if native.declaration.module() == &module.identity
                    && authored.insert(&native.declaration, native).is_some()
                {
                    return Err(DefinitionReferenceError::InvalidContract.into());
                }
            }
            for (index, table) in module.vtables.iter().enumerate() {
                poll(cancel)?;
                tables.insert(
                    &table.application,
                    interfaces.table(&module.identity, index as u32),
                );
            }
        }
        let mut declarations = HashMap::new();
        for (placement, source) in sources {
            poll(cancel)?;
            if let Some(&declaration) = authored.get(source) {
                declarations.insert(placement, declaration);
            }
        }
        let mut exact = HashMap::new();
        for (index, body) in program.functions.iter().enumerate() {
            poll(cancel)?;
            if body.identity.generated.is_some() {
                exact.insert(
                    &body.identity,
                    BodyIndex::from_wire(FunctionRef::new(index)),
                );
            }
        }
        Ok(Self {
            functions,
            aggregates,
            declarations,
            exact,
            tables,
            native: owner_imports(imports(program), cancel)?,
            task_storage: task_storage && future_storage,
        })
    }

    fn prepare(
        &self,
        bindings: Option<&NativeBindings>,
        storage: &ManagedStorage,
        import: &NativeImport,
        cancel: &CancellationToken,
    ) -> Result<PendingImport, LinkError> {
        if let Some(FoundationNative::RangeBound(kind)) =
            FoundationNative::for_id(&import.instance.declaration)
        {
            return Ok(PendingImport::Fixed(NativeAdmission::RangeBound(kind)));
        }
        // Bare provider metadata supplies no route. The checked declaration
        // describes the call; only the matching installation supplies a carrier.
        let Some(&authored) = self.declarations.get(&import.instance.declaration) else {
            return Ok(PendingImport::unavailable(NativeLinkFault::Unsupported));
        };
        let (invoker, encoding) = match NativeBindings::link(bindings, import, authored, storage) {
            Ok(linked) => linked,
            Err(error) => return Ok(PendingImport::unavailable(error)),
        };
        if matches!(invoker, NativeInvoker::Task(_)) && !self.task_storage {
            return Ok(PendingImport::unavailable(NativeLinkFault::Mismatch));
        }
        if !matches!(invoker, NativeInvoker::HostHandles(_))
            && import
                .signature
                .params
                .iter()
                .chain(iter::once(&import.signature.result))
                .any(|ty| matches!(ty.kind(), TyKind::Host(_)))
        {
            return Ok(PendingImport::unavailable(NativeLinkFault::Mismatch));
        }
        let result = match self.prepare_result(import, encoding) {
            Ok(result) => result,
            Err(error) => return Ok(PendingImport::unavailable(error)),
        };
        if matches!(invoker, NativeInvoker::Scalar(_))
            && !matches!(result, PreparedNativeResult::Scalar)
        {
            return Ok(PendingImport::unavailable(NativeLinkFault::Mismatch));
        }
        let mut selected = Vec::with_capacity(import.callables.len());
        for callback in &import.callables {
            poll(cancel)?;
            match self.callback(callback) {
                Ok(target) => selected.push(target),
                Err(error) => return Ok(PendingImport::unavailable(error)),
            }
        }
        let payload_tags = if matches!(invoker, NativeInvoker::Plain(_) | NativeInvoker::Bound(_)) {
            storage.payload_tags(&import.signature.params)
        } else {
            Box::default()
        };
        Ok(PendingImport::Ordinary(PendingCall {
            payload_tags,
            invoker,
            selected,
            result,
        }))
    }

    fn prepare_result(
        &self,
        import: &NativeImport,
        encoding: ResultEncoding,
    ) -> Result<PreparedNativeResult, NativeLinkFault> {
        let result = &import.signature.result;
        if result.is_never() {
            return if matches!(encoding, ResultEncoding::Never) && import.result_adapter.is_none() {
                Ok(PreparedNativeResult::Never)
            } else {
                Err(NativeLinkFault::Mismatch)
            };
        }
        let (provider_result, vtable) = if let Some(adapter) = &import.result_adapter {
            let table = self
                .tables
                .get(&adapter.implementation)
                .copied()
                .ok_or(NativeLinkFault::Missing)?;
            (&adapter.receiver, Some(table))
        } else {
            (result, None)
        };
        if matches!(result.kind(), TyKind::Host(_)) {
            return if matches!(encoding, ResultEncoding::Direct) && vtable.is_none() {
                Ok(PreparedNativeResult::Host)
            } else {
                Err(NativeLinkFault::Mismatch)
            };
        }
        // The script observes a box, but the provider returns its concrete
        // receiver. Resolve the bank before preparing a reference decoder.
        if let Some(application) = vtable
            && SlotBank::for_value(provider_result) == SlotBank::Scalar
        {
            return if matches!(encoding, ResultEncoding::Direct) {
                Ok(PreparedNativeResult::ScalarInterface {
                    receiver: provider_result.clone(),
                    application,
                })
            } else {
                Err(NativeLinkFault::Mismatch)
            };
        }
        if SlotBank::for_value(result) == SlotBank::Ref {
            let encoding = match encoding {
                ResultEncoding::Ordering => {
                    PreparedRefResult::Ordering(self.aggregates.native_ordering(provider_result)?)
                }
                ResultEncoding::Direct => PreparedRefResult::Direct(provider_result.clone()),
                ResultEncoding::Never => return Err(NativeLinkFault::Mismatch),
                ResultEncoding::Option => {
                    let (layout, payload) = self.aggregates.native_option(provider_result)?;
                    PreparedRefResult::Option(layout, payload.clone())
                }
                ResultEncoding::ScalarResult(variants) => {
                    self.aggregates
                        .check_scalar_result(provider_result, variants)?;
                    PreparedRefResult::ScalarResult {
                        error_variants: variants.len(),
                    }
                }
            };
            Ok(PreparedNativeResult::Ref { encoding, vtable })
        } else if !matches!(encoding, ResultEncoding::Direct) {
            Err(NativeLinkFault::Mismatch)
        } else if matches!(result.kind(), TyKind::Builtin(BuiltinType::Unit)) {
            Ok(PreparedNativeResult::Unit)
        } else {
            Ok(PreparedNativeResult::Scalar)
        }
    }

    fn callback(
        &self,
        callback: &NativeCallableApplication,
    ) -> Result<PendingCallback, NativeLinkFault> {
        match &callback.implementation {
            CallableImplementation::Script => {
                let target = match callback.origin {
                    NativeCallableOrigin::Implementation => self
                        .functions
                        .by_identity
                        .get(&callback.instance)
                        .copied()
                        .map(ClosureTarget::Named),
                    NativeCallableOrigin::ProtocolAdapter => self
                        .exact
                        .get(&callback.instance)
                        .copied()
                        .map(ClosureTarget::Exact),
                };
                target
                    .map(PendingCallback::Script)
                    .ok_or(NativeLinkFault::Missing)
            }
            CallableImplementation::Native(binding) => {
                if callback.origin != NativeCallableOrigin::Implementation
                    || FoundationNative::for_id(&callback.instance.declaration).is_some()
                    || FoundationNative::for_id(binding).is_some()
                {
                    return Err(NativeLinkFault::Unsupported);
                }
                let &(index, target) = self
                    .native
                    .get(&callback.instance)
                    .ok_or(NativeLinkFault::Missing)?;
                if target.binding != *binding || target.signature != callback.signature {
                    return Err(NativeLinkFault::Mismatch);
                }
                Ok(PendingCallback::Native(index))
            }
            CallableImplementation::Required => Err(NativeLinkFault::Unsupported),
        }
    }
}

#[derive(Clone, Copy)]
enum PendingCallback {
    Script(ClosureTarget),
    /// Dense import ordinal, not a lineage slot.
    Native(usize),
}

struct PendingCall {
    payload_tags: Box<[Option<u16>]>,
    invoker: NativeInvoker,
    selected: Vec<PendingCallback>,
    result: PreparedNativeResult,
}

impl PendingCall {
    fn relocate(
        self,
        import: &NativeImport,
        admissions: &[NativeAdmission],
        cancel: &CancellationToken,
    ) -> Result<PreparedNativeCall, LinkError> {
        // Verify every dependency, even when no adapter retains an ordinal table.
        #[cfg(test)]
        let mut selected = Vec::with_capacity(self.selected.len());
        for target in self.selected {
            poll(cancel)?;
            let _target = match target {
                PendingCallback::Script(target) => InterfaceTarget::Script(target),
                PendingCallback::Native(index) => {
                    let NativeAdmission::Ordinary(slot) = admissions[index] else {
                        return Err(DefinitionReferenceError::InvalidContract.into());
                    };
                    InterfaceTarget::Native(slot)
                }
            };
            #[cfg(test)]
            selected.push(_target);
        }
        let mut argument_counts = [0, 0];
        for ty in &import.signature.params {
            let bank = match SlotBank::for_value(ty) {
                SlotBank::Ref => 0,
                SlotBank::Scalar => 1,
            };
            argument_counts[bank] += 1;
        }
        Ok(PreparedNativeCall {
            payload_tags: self.payload_tags,
            invoker: self.invoker,
            #[cfg(test)]
            selected: selected.into_boxed_slice(),
            signature: import.signature.clone(),
            argument_counts,
            result: self.result,
        })
    }
}

enum PendingImport {
    Ordinary(PendingCall),
    Fixed(NativeAdmission),
}

impl PendingImport {
    fn unavailable(error: NativeLinkFault) -> Self {
        Self::Fixed(NativeAdmission::Unavailable(error))
    }
}

fn reject_unavailable(
    pending: &mut [PendingImport],
    cancel: &CancellationToken,
) -> Result<(), LinkError> {
    let mut dependents = vec![Vec::new(); pending.len()];
    let mut rejected = Vec::new();
    for (index, entry) in pending.iter().enumerate() {
        poll(cancel)?;
        match entry {
            PendingImport::Fixed(NativeAdmission::Unavailable(source)) => {
                rejected.push((index, *source))
            }
            PendingImport::Fixed(_) => {}
            PendingImport::Ordinary(call) => {
                for &callback in &call.selected {
                    poll(cancel)?;
                    if let PendingCallback::Native(target) = callback {
                        dependents[target].push(index);
                    }
                }
            }
        }
    }
    // Walk reverse edges from direct failures. Healthy cycles need no special
    // ordering, and every newly rejected adapter is queued only once.
    while let Some((target, source)) = rejected.pop() {
        for &caller in &dependents[target] {
            poll(cancel)?;
            if matches!(pending[caller], PendingImport::Ordinary(_)) {
                pending[caller] = PendingImport::unavailable(source);
                rejected.push((caller, source));
            }
        }
    }
    Ok(())
}

fn normalize(
    witness: &NativeWitness,
    projection: &Projection,
    cancel: &CancellationToken,
) -> Result<NativeWitness, LinkError> {
    // An importer is a module identity, not an authored declaration occurrence.
    Ok(NativeWitness::new(
        &witness.importer,
        projection.normalize(&witness.import, cancel)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        InterfaceTarget, NativeAdmission, NativeTargets, PendingCall, PendingCallback,
        PendingImport, owner_imports, reject_unavailable,
    };
    use crate::{
        code::{SlotPlan, aggregate::AggregateContracts},
        native::binding::{
            NativeFault, NativeInvoker, NativeLinkFault, NativeOutput, PreparedNativeResult,
        },
        vm::native::NativeCtx,
    };
    use kagari_base::identity::DefinitionKind;
    use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
    use kagari_exec::{
        declarations::callable::CallableImplementation,
        effects::EffectSet,
        exec_types::ConcreteFunctionIdentity,
        native_import::{
            NativeImport, binding_id,
            callables::{NativeCallableApplication, NativeCallableOrigin},
        },
    };
    use kagari_types::{
        callable::Signature,
        language::{Protocol, operation::NativeCallableRequirement},
        scalar::BuiltinType,
        ty::{NominalTy, Ty},
    };

    fn import(owner: &ModuleIdentity) -> NativeImport {
        let declaration = binding_id(owner, "target").unwrap();
        NativeImport {
            instance: ConcreteFunctionIdentity {
                declaration: declaration.clone(),
                arguments: vec![],
                generated: None,
            },
            binding: declaration,
            signature: Signature {
                params: vec![
                    Ty::builtin(BuiltinType::String),
                    Ty::builtin(BuiltinType::I32),
                    Ty::builtin(BuiltinType::String),
                ],
                result: Ty::builtin(BuiltinType::I32),
            },
            receiver_access: None,
            result_adapter: None,
            requirements: vec![],
            callables: vec![],
        }
    }

    fn pending(targets: &[usize]) -> PendingImport {
        fn invoke(_: NativeCtx<'_, '_>, _: [usize; 2]) -> Result<NativeOutput, NativeFault> {
            unreachable!("cold linker test must not invoke a provider")
        }

        PendingImport::Ordinary(PendingCall {
            payload_tags: Box::default(),
            invoker: NativeInvoker::Plain(invoke),
            selected: targets
                .iter()
                .copied()
                .map(PendingCallback::Native)
                .collect(),
            result: PreparedNativeResult::Scalar,
        })
    }

    #[test]
    fn selected_native_healthy_cycle_relocates_to_stable_slots() {
        let cancel = CancellationToken::default();
        let mut calls = [pending(&[1, 0]), pending(&[0])];
        reject_unavailable(&mut calls, &cancel).unwrap();
        let [PendingImport::Ordinary(first), PendingImport::Ordinary(_)] = calls else {
            panic!("installed cycles must be admitted");
        };
        let import = import(&ModuleIdentity::root("provider"));
        let call = first
            .relocate(
                &import,
                &[NativeAdmission::Ordinary(19), NativeAdmission::Ordinary(4)],
                &cancel,
            )
            .unwrap();
        assert!(matches!(
            call.selected.as_ref(),
            [InterfaceTarget::Native(4), InterfaceTarget::Native(19)]
        ));
        assert_eq!(call.argument_counts, [2, 1]);
        assert_eq!(call.signature, import.signature);
    }

    #[test]
    fn selected_native_failure_excludes_the_transitive_callers_of_a_cycle() {
        let cancel = CancellationToken::default();
        let mut calls = [
            pending(&[1]),
            pending(&[2, 3]),
            pending(&[1]),
            PendingImport::unavailable(NativeLinkFault::Mismatch),
            pending(&[4]),
        ];
        reject_unavailable(&mut calls, &cancel).unwrap();
        assert!(calls[..4].iter().all(|entry| matches!(
            entry,
            PendingImport::Fixed(NativeAdmission::Unavailable(NativeLinkFault::Mismatch))
        )));
        assert!(matches!(calls[4], PendingImport::Ordinary(_)));
    }

    #[test]
    fn selected_native_target_uses_only_the_exact_owner_import() {
        let cancel = CancellationToken::default();
        let owner = ModuleIdentity::root("provider");
        let importer = ModuleIdentity::root("consumer");
        let target = import(&owner);
        let interface = Protocol::Hash.definition();
        let member = interface.child(DefinitionKind::Method, "hash", 0).unwrap();
        let mut selected = NativeCallableApplication {
            origin: NativeCallableOrigin::Implementation,
            requirement: NativeCallableRequirement {
                receiver: target.signature.params[0].clone(),
                interface: NominalTy {
                    declaration: interface,
                    arguments: vec![],
                    associated_types: Default::default(),
                },
                member,
                arguments: vec![],
            },
            instance: target.instance.clone(),
            implementation: CallableImplementation::Native(target.binding.clone()),
            signature: target.signature.clone(),
            effects: EffectSet::native_call(),
        };
        let functions = SlotPlan {
            inherited: 0,
            by_identity: Default::default(),
            wire_to_stable: vec![],
            stable_to_body: vec![],
        };
        let aggregates = AggregateContracts::default();
        let mut targets = NativeTargets {
            functions: &functions,
            aggregates: &aggregates,
            declarations: Default::default(),
            exact: Default::default(),
            tables: Default::default(),
            native: owner_imports([(&importer, &target)].into_iter(), &cancel).unwrap(),
            task_storage: false,
        };
        assert!(matches!(
            targets.callback(&selected),
            Err(NativeLinkFault::Missing)
        ));
        targets.native = owner_imports(
            [(&importer, &target), (&owner, &target)].into_iter(),
            &cancel,
        )
        .unwrap();
        assert!(matches!(
            targets.callback(&selected),
            Ok(PendingCallback::Native(1))
        ));
        selected.implementation =
            CallableImplementation::Native(binding_id(&owner, "different").unwrap());
        assert!(matches!(
            targets.callback(&selected),
            Err(NativeLinkFault::Mismatch)
        ));
        selected.implementation = CallableImplementation::Native(target.binding.clone());
        selected.signature.result = Ty::builtin(BuiltinType::U32);
        assert!(matches!(
            targets.callback(&selected),
            Err(NativeLinkFault::Mismatch)
        ));
    }
}
