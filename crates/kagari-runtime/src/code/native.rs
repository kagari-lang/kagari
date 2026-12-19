//! Cold admission and relocation for ordinary calls; runtime indexes only the current table.

mod storage;

use std::{
    collections::{HashMap, HashSet},
    iter,
};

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
    ClosureTarget, LinkError, NativeMemberEntry, ProgramImage, SlotPlan,
    aggregate::AggregateContracts,
    interfaces::{InterfaceLink, InterfaceTarget},
    poll,
};

#[derive(Debug, Default)]
pub(super) struct NativeSlots {
    by_import: HashMap<Import, (u32, Visibility)>,
    retained_members: HashSet<u32>,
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

    pub(super) fn has_buffer(&self) -> bool {
        self.storage.has_buffer()
    }
}

impl AdmittedNatives {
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
                match self.imports[owner][import as usize] {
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
        targets: &NativeTargets<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let NativeProviders { bindings, storage } = providers;
        let mut pending = Vec::new();
        for (_, import) in imports(program) {
            poll(cancel)?;
            let call = targets.prepare(bindings, &storage, import, cancel);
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
                if !bindings.is_some_and(|b| b.permits_member(id, arguments.len(), *has_receiver)) {
                    return Err(LinkError::NativeImport {
                        declaration: id.clone(),
                        source: NativeLinkFault::Mismatch,
                    });
                }
            }
        }
        Self::relocate(program, pending, storage, previous, cancel)
    }

    fn relocate(
        program: &CompactProgram,
        pending: Vec<PendingImport>,
        storage: ManagedStorage,
        previous: Option<&NativeSlots>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut slots = NativeSlots::default();
        if let Some(previous) = previous {
            slots.len = previous.len;
            slots
                .retained_members
                .clone_from(&previous.retained_members);
        }
        let mut admissions = Vec::with_capacity(pending.len());
        for ((importer, import), entry) in imports(program).zip(&pending) {
            poll(cancel)?;
            let slot = match entry {
                PendingImport::Fixed(admission) => {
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
                    if slots.by_import.insert(key, (slot, import.access)).is_some() {
                        return Err(DefinitionReferenceError::InvalidContract.into());
                    }
                    slot
                }
            };
            admissions.push(NativeAdmission::Ordinary(slot));
        }
        let mut dispatch = Vec::new();
        dispatch
            .try_reserve_exact(slots.len)
            .map_err(|_| LinkError::Allocation("native slots"))?;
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
    functions: &'a SlotPlan,
    aggregates: &'a AggregateContracts,
    packed_enums: &'a PackedEnums,
    tables: Vec<Vec<u32>>,
    bases: Vec<usize>,
    task_storage: bool,
}

impl<'a> NativeTargets<'a> {
    pub(super) fn new(
        program: &'a CompactProgram,
        functions: &'a SlotPlan,
        interfaces: &InterfaceLink<'_>,
        aggregates: &'a AggregateContracts,
        packed_enums: &'a PackedEnums,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut tables = Vec::new();
        let mut bases = Vec::new();
        let mut base = 0;
        let mut task_storage = false;
        for module in &program.modules {
            poll(cancel)?;
            bases.push(base);
            base += module.native_imports.len();
            if module.identity == *TASK_MODULE {
                task_storage = valid_task_storage(module);
            }
            let mut local = Vec::new();
            for index in 0..module.vtables.len() {
                poll(cancel)?;
                local.push(interfaces.table(&module.identity, index as u32));
            }
            tables.push(local);
        }
        Ok(Self {
            program,
            functions,
            aggregates,
            packed_enums,
            tables,
            bases,
            task_storage,
        })
    }

    fn prepare(
        &self,
        bindings: Option<&NativeBindings>,
        storage: &ManagedStorage,
        import: &Native,
        cancel: &CancellationToken,
    ) -> Result<PendingImport, NativeLinkFault> {
        if let Some(FoundationNative::RangeBound(kind)) =
            FoundationNative::for_id(&import.instance.declaration)
        {
            return Ok(PendingImport::Fixed(NativeAdmission::RangeBound(kind)));
        }
        let (invoker, encoding) = NativeBindings::link(
            bindings,
            self.program,
            import,
            storage,
            self.packed_enums,
            cancel,
        )?;
        if matches!(invoker, NativeInvoker::Task(_)) && !self.task_storage {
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
                CompactTarget::Function(id) => PendingCallback::Script(self.functions.target(id)),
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
                Some(self.tables[row.owner.index()][row.index as usize]),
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
            [InterfaceTarget::Native(4), InterfaceTarget::Native(19)]
        ));
        assert_eq!(call.argument_counts, [2, 1]);
        assert_eq!(call.signature, import.signature);
    }
}
