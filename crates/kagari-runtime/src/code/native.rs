//! Admit new provider applications and relocate references to stable slots.

mod storage;

#[cfg(test)]
mod patch_tests;

use self::storage::BufferElements;
#[cfg(test)]
use super::{CodeLease, machine::Addresses};
use std::{iter, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, references::DefinitionReferenceError},
};
use kagari_bytecode::{
    evidence::Import,
    program::{
        CompactProgram, CompactTarget, ModuleRef,
        contract::{ExportTarget, Native},
    },
    word::{DecodedInstruction, Operands},
};
use kagari_exec::{
    abi::representation::SlotBank, exec_types::ConcreteFunctionIdentity,
    layout::storage::PackedEnums, native_import::foundation::FoundationNative,
};
use kagari_types::{range::RangeKind, scalar::BuiltinType, ty::TyKind, visibility::Visibility};
use rpds::{HashTrieMapSync, HashTrieSetSync, VectorSync};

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
    ClosureTarget, LinkError, NativeMemberEntry, ProgramImage, StagedProgram, WireSlots,
    aggregate::AggregateContracts,
    interfaces::{InterfaceLink, InterfaceTarget},
    poll,
};

#[derive(Debug, Clone, Default)]
pub(super) struct NativeSlots {
    by_import: HashTrieMapSync<Import, (u32, Visibility)>,
    retained_members: HashTrieSetSync<u32>,
    /// The next absolute slot, including the installed prefix for a patch.
    len: usize,
}

impl NativeSlots {
    pub(in crate::code) fn retained_member(
        &self,
        importer: &ModuleIdentity,
        instance: &ConcreteFunctionIdentity,
    ) -> Option<u32> {
        let (slot, _) = self.by_import.get(&Import {
            importer: importer.clone(),
            instance: instance.clone(),
        })?;
        self.retained_members.contains(slot).then_some(*slot)
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum NativeAdmission {
    Ordinary(u32),
    RangeBound(RangeKind),
}

#[derive(Debug)]
pub(super) struct NativeDispatch {
    /// Applications have absolute slots. A patch shares the installed
    /// prefix, including its provider-specific result and callback plans.
    calls: VectorSync<Option<PreparedNativeCall>>,
    storage: Arc<ManagedStorage>,
    /// TaskScope and SpawnError were checked together in the complete module.
    /// A patch can omit either layout when introducing a new Task application.
    task_storage: bool,
}

impl NativeDispatch {
    /// Test providers can also invoke a helper by ordinal. Only the suffix
    /// uses local indices into the new batch.
    #[cfg(test)]
    pub(super) fn bind_helpers(
        &mut self,
        base: Option<&Self>,
        units: &[Arc<CodeLease>],
        mut addresses: Option<&mut Addresses>,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        for i in base.map_or(0, |d| d.calls.len())..self.calls.len() {
            poll(cancel)?;
            let Some(call) = self.calls.get_mut(i).and_then(Option::as_mut) else {
                continue;
            };
            for (target, owner) in &mut call.selected {
                poll(cancel)?;
                if let InterfaceTarget::Script(ClosureTarget::Exact(index)) = target {
                    let unit = &units[index.index() as usize];
                    if let Some(addresses) = &mut addresses {
                        addresses.retain(unit, cancel)?;
                    }
                    *owner = Some(Arc::clone(unit));
                }
            }
        }
        Ok(())
    }

    #[cfg(any(test, feature = "patch-tests"))]
    pub(super) fn has_buffer(&self) -> bool {
        self.storage.has_buffer()
    }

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
    storage: Arc<ManagedStorage>,
    /// Only P3 references can reuse a call without checking its provider again.
    patch: Option<&'a StagedProgram>,
}

impl<'a> NativeProviders<'a> {
    pub(super) fn link(
        program: &CompactProgram,
        bindings: Option<&'a NativeBindings>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let storage = storage::link(program, bindings.map(NativeBindings::storage), cancel)?;
        Ok(Self {
            bindings,
            storage: Arc::new(storage),
            patch: None,
        })
    }

    pub(super) fn has_buffer(&self) -> bool {
        self.storage.has_buffer()
    }
}

impl AdmittedNatives {
    /// P3 already selected each imported contract using its importer and Key.
    /// Only new calls and newly required member witnesses enter the draft.
    #[cfg(any(test, feature = "patch-tests"))]
    pub(super) fn patch(
        program: &CompactProgram,
        base: &StagedProgram,
        targets: &NativeTargets<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let providers = NativeProviders {
            bindings: base.reload.native_bindings.as_deref(),
            storage: Arc::clone(&base.image.natives.storage),
            patch: Some(base),
        };
        Self::link(program, providers, None, targets, cancel)
    }

    /// Only direct method sites also expose a retained member handle.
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
                if let NativeAdmission::Ordinary(slot) = self.imports[owner][import as usize]
                    && id.kind() == Some(DefinitionKind::Method)
                    && !self.slots.retained_members.contains(&slot)
                {
                    // Keep the importer-owned witness even if a later
                    // replacement removes the direct call site.
                    self.slots.retained_members.insert_mut(slot);
                }
            }
        }
        Ok(())
    }

    pub(super) fn link(
        program: &CompactProgram,
        providers: NativeProviders<'_>,
        previous: Option<&NativeSlots>,
        targets: &NativeTargets<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        poll(cancel)?;
        let task_storage = providers
            .patch
            .map_or(targets.task_storage, |base| base.image.natives.task_storage);
        let mut pending = Vec::new();
        let mut elements = BufferElements::default();
        for (importer, import) in imports(program) {
            poll(cancel)?;
            pending
                .try_reserve(1)
                .map_err(|_| LinkError::Allocation("native imports"))?;
            if let Some(FoundationNative::RangeBound(kind)) =
                FoundationNative::for_id(&import.instance.declaration)
            {
                pending.push(PendingImport::Resolved(NativeAdmission::RangeBound(kind)));
                continue;
            }
            if let Some(base) = providers.patch {
                // Installed descriptors in this program need not repeat their
                // callbacks or adapter. Both remain in the dispatch prefix.
                let key = Import {
                    importer: importer.clone(),
                    instance: import.instance.clone(),
                };
                if let Some(&(slot, _)) = base.reload.native_slots.by_import.get(&key) {
                    pending.push(PendingImport::Resolved(NativeAdmission::Ordinary(slot)));
                    continue;
                }
                if providers.bindings.is_some_and(|b| b.storage().has_buffer()) {
                    elements.check_import(
                        program,
                        import,
                        providers.storage.has_buffer(),
                        cancel,
                    )?;
                }
            }
            let call = targets.prepare(&providers, task_storage, import, cancel);
            poll(cancel)?;
            pending.push(call.map_err(|source| LinkError::NativeImport {
                declaration: import.instance.declaration.clone(),
                source,
            })?);
        }
        // M1 validated each target and its argument suffix. B2 also needs
        // the selected provider's interpretation of that same signature.
        for module in &program.modules {
            for export in &module.exports {
                poll(cancel)?;
                let ExportTarget::Member {
                    arguments,
                    has_receiver,
                    target: CompactTarget::Native(row),
                    ..
                } = &export.target
                else {
                    continue;
                };
                let import = &program.modules[row.owner.index()].native_imports[row.index as usize];
                let id = &import.instance.declaration;
                if !providers
                    .bindings
                    .is_some_and(|b| b.permits_member(id, arguments.len(), *has_receiver))
                {
                    return Err(LinkError::NativeImport {
                        declaration: id.clone(),
                        source: NativeLinkFault::Mismatch,
                    });
                }
            }
        }
        Self::relocate(program, pending, providers, task_storage, previous, cancel)
    }

    fn relocate(
        program: &CompactProgram,
        pending: Vec<PendingImport>,
        providers: NativeProviders<'_>,
        task_storage: bool,
        previous: Option<&NativeSlots>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut slots = providers
            .patch
            .map(|base| base.reload.native_slots.clone())
            .unwrap_or_default();
        let first = slots.len;
        if let Some(previous) = previous {
            slots.len = previous.len;
            slots
                .retained_members
                .clone_from(&previous.retained_members);
        }
        let mut admissions = Vec::new();
        admissions
            .try_reserve_exact(pending.len())
            .map_err(|_| LinkError::Allocation("native admissions"))?;
        for ((importer, import), entry) in imports(program).zip(&pending) {
            poll(cancel)?;
            let slot = match entry {
                PendingImport::Resolved(admission) => {
                    admissions.push(*admission);
                    continue;
                }
                PendingImport::Ordinary(_) => {
                    let key = Import {
                        importer: importer.clone(),
                        instance: import.instance.clone(),
                    };
                    // The installation is immutable for the whole lineage.
                    // It fixes each binding's ABI, loan, callbacks and adapter.
                    let slot = if let Some(&(slot, access)) =
                        previous.and_then(|old| old.by_import.get(&key))
                    {
                        if access != import.access {
                            return Err(LinkError::NativeImport {
                                declaration: key.instance.declaration,
                                source: NativeLinkFault::Mismatch,
                            });
                        }
                        slot
                    } else {
                        let slot =
                            u32::try_from(slots.len).map_err(|_| LinkError::NativeSlotLimit)?;
                        slots.len = slots.len.checked_add(1).ok_or(LinkError::NativeSlotLimit)?;
                        slot
                    };
                    if slots.by_import.contains_key(&key) {
                        return Err(DefinitionReferenceError::InvalidContract.into());
                    }
                    slots.by_import.insert_mut(key, (slot, import.access));
                    slot
                }
            };
            admissions.push(NativeAdmission::Ordinary(slot));
        }
        let mut dispatch = Vec::new();
        let count = slots.len - first;
        dispatch
            .try_reserve_exact(count)
            .map_err(|_| LinkError::Allocation("native slots"))?;
        dispatch.resize_with(count, || None);
        for (((_, import), entry), &admission) in imports(program).zip(pending).zip(&admissions) {
            poll(cancel)?;
            if let (PendingImport::Ordinary(call), NativeAdmission::Ordinary(slot)) =
                (entry, admission)
            {
                dispatch[slot as usize - first] =
                    Some(call.relocate(import, &admissions, cancel)?);
            }
        }
        let mut calls = providers
            .patch
            .map(|base| base.image.natives.calls.clone())
            .unwrap_or_default();
        for call in dispatch {
            poll(cancel)?;
            calls.push_back_mut(call);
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
                calls,
                storage: providers.storage,
                task_storage,
            },
        })
    }
}

fn imports(program: &CompactProgram) -> impl Iterator<Item = (&ModuleIdentity, &Native)> {
    program.modules.iter().flat_map(|module| {
        module
            .native_imports
            .iter()
            .map(|import| (&module.identity, import))
    })
}

pub(super) struct NativeTargets<'a> {
    program: &'a CompactProgram,
    functions: &'a WireSlots,
    aggregates: &'a AggregateContracts,
    packed_enums: &'a PackedEnums,
    tables: &'a InterfaceLink,
    bases: Vec<usize>,
    task_storage: bool,
}

impl<'a> NativeTargets<'a> {
    pub(super) fn new(
        program: &'a CompactProgram,
        functions: &'a WireSlots,
        interfaces: &'a InterfaceLink,
        aggregates: &'a AggregateContracts,
        packed_enums: &'a PackedEnums,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut bases = Vec::new();
        bases
            .try_reserve_exact(program.modules.len())
            .map_err(|_| LinkError::Allocation("native import bases"))?;
        let mut base = 0usize;
        let mut task_storage = false;
        for module in &program.modules {
            poll(cancel)?;
            bases.push(base);
            base = base
                .checked_add(module.native_imports.len())
                .ok_or(LinkError::NativeSlotLimit)?;
            if module.identity == *TASK_MODULE {
                task_storage = valid_task_storage(module);
            }
        }
        Ok(Self {
            program,
            functions,
            aggregates,
            packed_enums,
            tables: interfaces,
            bases,
            task_storage,
        })
    }

    fn prepare(
        &self,
        providers: &NativeProviders<'_>,
        task_storage: bool,
        import: &Native,
        cancel: &CancellationToken,
    ) -> Result<PendingImport, NativeLinkFault> {
        let storage = &providers.storage;
        let (invoker, encoding) = NativeBindings::link(
            providers.bindings,
            self.program,
            import,
            storage,
            self.packed_enums,
            |id, expected, signature| {
                let Some(base) = providers.patch else {
                    return false;
                };
                let Some(&Some(slot)) = self.functions.get(id.index()) else {
                    return false;
                };
                base.function_ref(expected) == Some(slot)
                    && base
                        .image
                        .function(slot)
                        .is_some_and(|f| f.signature == *signature)
            },
            cancel,
        )?;
        if matches!(invoker, NativeInvoker::Task(_)) && !task_storage {
            return Err(NativeLinkFault::Mismatch);
        }
        if !matches!(invoker, NativeInvoker::HostHandles(_))
            && import
                .signature
                .params
                .iter()
                .chain(iter::once(&import.signature.result))
                .any(|ty| matches!(ty.kind(), TyKind::Host(_)))
        {
            return Err(NativeLinkFault::Mismatch);
        }
        let result = self.prepare_result(import, encoding)?;
        if matches!(invoker, NativeInvoker::Scalar(_))
            && !matches!(result, PreparedNativeResult::Scalar)
        {
            return Err(NativeLinkFault::Mismatch);
        }
        let selected = import
            .callbacks
            .iter()
            .map(|&callback| match callback {
                CompactTarget::Function(id) => {
                    PendingCallback::Script(ClosureTarget::link(self.functions, id))
                }
                CompactTarget::Native(row) => {
                    PendingCallback::Native(self.bases[row.owner.index()] + row.index as usize)
                }
            })
            .collect();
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
        import: &Native,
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
        let (provider_result, vtable) = if let Some(row) = import.result_adapter {
            let (_, table) = self.program.dispatch(row).ok_or(NativeLinkFault::Missing)?;
            (
                &table.receiver,
                Some(self.tables.table(row.owner.index(), row.index)),
            )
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
        import: &Native,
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
            selected.push((_target, None));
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
    Resolved(NativeAdmission),
}

#[cfg(test)]
mod tests {
    use super::{InterfaceTarget, NativeAdmission, PendingCall, PendingCallback, PendingImport};
    use crate::{
        native::binding::{NativeFault, NativeInvoker, NativeOutput, PreparedNativeResult},
        vm::native::NativeCtx,
    };
    use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
    use kagari_bytecode::program::contract::Native;
    use kagari_exec::{exec_types::ConcreteFunctionIdentity, native_import::binding_id};
    use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty, visibility::Visibility};

    fn import(owner: &ModuleIdentity) -> Native {
        let declaration = binding_id(owner, "target").unwrap();
        Native {
            instance: ConcreteFunctionIdentity {
                declaration: declaration.clone(),
                arguments: vec![],
                generated: None,
            },
            access: Visibility::Public,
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
            callbacks: vec![],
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
        let calls = [pending(&[1, 0]), pending(&[0])];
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
            [
                (InterfaceTarget::Native(4), None),
                (InterfaceTarget::Native(19), None)
            ]
        ));
        assert_eq!(call.argument_counts, [2, 1]);
        assert_eq!(call.signature, import.signature);
    }
}
