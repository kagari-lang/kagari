use super::{
    ActiveSlot, BodyIndex, ClosureTarget, ExecPc, LinkError, PreparedFunc, SlotPlan, StagedProgram,
    native::NativeAdmission, poll,
};
use crate::native::binding::NativeLinkFault;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    evidence::Dispatch,
    program::{
        CompactModule, CompactTarget,
        contract::{Call, Row},
    },
    verify::VerifiedVTableAbi,
};
use kagari_exec::{
    abi::representation::SlotType,
    jit::{JitBody, LeafExport},
};
use kagari_types::{
    callable::Signature,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    mem,
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct InterfaceCall {
    view: ViewId,
    slot: u32,
    known: Option<KnownMethod>,
}

/// A contract may be shared across sites. Bound its storage to the first
/// proved Script site. Every other PC still performs dynamic selection.
#[derive(Clone, Copy, Debug)]
struct KnownMethod {
    pc: ExecPc,
    application: u32,
    body: BodyIndex,
}

impl InterfaceCall {
    /// Only active callers can use this image-local body index.
    #[inline]
    pub(crate) fn known(self, pc: ExecPc, application: u32) -> Option<BodyIndex> {
        let known = self.known?;
        (known.pc == pc && known.application == application).then_some(known.body)
    }
}

/// An existing linked interface call selected from declared public metadata.
pub(crate) struct ReflectedInterfaceCall {
    pub(crate) lineage: u64,
    pub(crate) receiver: Ty,
    pub(crate) source: ViewId,
    pub(crate) call: InterfaceCall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ViewId(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InterfaceTarget {
    Script(ClosureTarget),
    Native(u32),
}

#[derive(Debug)]
struct Application<T = InterfaceTarget> {
    view: ViewId,
    // Stable application IDs in verified supplier ancestry order.
    ancestors: Box<[u32]>,
    targets: Box<[T]>,
}

struct PendingApplication {
    table: Application<PendingTarget>,
}

#[derive(Clone, Copy)]
enum PendingTarget {
    Script(ClosureTarget),
    Native(Row),
}

#[derive(Debug, Default)]
pub(crate) struct InterfaceTables {
    applications: Box<[Application]>,
    // The direct machine projection of those same resolved applications.
    pub(super) rows: Box<[usize]>,
}

impl InterfaceTables {
    /// Flatten the resolved VM applications for native calls. Bases
    /// before a method row address the same ancestors in reverse order.
    /// Reserve one final null binding for unresolved and Native targets.
    pub(super) fn bind_native(
        &mut self,
        active: &[ActiveSlot],
        projected: &mut [Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        if projected.is_empty() {
            return Ok(());
        }
        let mut rows = Vec::new();
        rows.try_reserve_exact(self.applications.len())
            .map_err(|_| LinkError::Allocation("native dispatch rows"))?;
        let mut offset = self.applications.len();
        for app in &self.applications {
            poll(cancel)?;
            let base = offset
                .checked_add(app.ancestors.len())
                .ok_or(LinkError::InterfaceSlotLimit)?;
            rows.push(base);
            offset = base
                .checked_add(app.targets.len())
                .ok_or(LinkError::InterfaceSlotLimit)?;
        }
        rows.try_reserve_exact(offset - rows.len())
            .map_err(|_| LinkError::Allocation("native dispatch rows"))?;
        let mut next = active.len();
        for app in &self.applications {
            poll(cancel)?;
            for &ancestor in app.ancestors.iter().rev() {
                poll(cancel)?;
                rows.push(rows[ancestor as usize]);
            }
            for &target in &app.targets {
                poll(cancel)?;
                rows.push(binding(target, active, projected, &mut next));
            }
        }
        self.rows = rows.into_boxed_slice();
        Ok(())
    }

    /// Resolve through the same box view and witness as ordinary selection.
    /// Native providers always use the general path.
    pub(super) fn bind_script(
        &self,
        caller: &mut PreparedFunc,
        pc: ExecPc,
        application: u32,
        slots: &[ActiveSlot],
    ) {
        let op = *caller.record(pc);
        let source = caller.interface_view(op.a());
        let call = &mut caller.interface_calls[op.extension().interface_contract() as usize];
        if call.known.is_none()
            && let Some(InterfaceTarget::Script(target)) = self.method(application, source, *call)
        {
            let body = match target {
                ClosureTarget::Named(slot) => slots[slot.index()].body,
                ClosureTarget::Exact(index) => index,
            };
            call.known = Some(KnownMethod {
                pc,
                application,
                body,
            });
        }
    }

    pub(crate) fn select_view(
        &self,
        application: u32,
        source: ViewId,
        target: ViewId,
    ) -> Option<u32> {
        let boxed = self.applications.get(application as usize)?;
        if boxed.view != source {
            return None;
        }
        if source == target {
            return Some(application);
        }
        boxed
            .ancestors
            .iter()
            .copied()
            .find(|&id| self.applications[id as usize].view == target)
    }

    pub(crate) fn method(
        &self,
        application: u32,
        source: ViewId,
        call: InterfaceCall,
    ) -> Option<InterfaceTarget> {
        let application = self.select_view(application, source, call.view)?;
        self.applications[application as usize]
            .targets
            .get(call.slot as usize)
            .copied()
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct InterfaceKey {
    owner: ModuleIdentity,
    access: Visibility,
    dispatch: Dispatch,
}

/// Both ID spaces are lineage-local and append-only. Signatures and ancestry
/// are checked once on the closed graph, before reserving application IDs.
#[derive(Debug, Default)]
pub(super) struct InterfaceSlots {
    applications: HashMap<InterfaceKey, u32>,
    views: HashMap<NominalTy, ViewId>,
}

impl StagedProgram {
    pub(crate) fn reflected_interface(&self, ty: &Ty) -> bool {
        let TyKind::Trait(interface) = ty.kind() else {
            return false;
        };
        self.reload.facts.public_view(interface).is_some()
    }

    pub(crate) fn reflected_interface_method(
        &self,
        receiver: &Ty,
        name: &str,
    ) -> Option<(ReflectedInterfaceCall, &Signature)> {
        let TyKind::Trait(interface) = receiver.kind() else {
            return None;
        };
        self.reload.facts.public_view(interface)?;
        let slots = &self.reload.interface_slots;
        let source = *slots.views.get(interface)?;
        let mut selected = None;
        let mut pending = vec![interface];
        let mut seen = HashSet::new();
        while let Some(target) = pending.pop() {
            if !seen.insert(target) {
                continue;
            }
            let view = self.reload.facts.view(target)?;
            pending.extend(view.parents.iter().rev());
            if view.access != Visibility::Public {
                continue;
            }
            let Some((slot, method)) = view
                .methods
                .iter()
                .enumerate()
                .find(|(_, method)| method.symbol == name)
            else {
                continue;
            };
            if selected.is_some() {
                return None;
            }
            selected = Some((
                ReflectedInterfaceCall {
                    lineage: self.image.code.lineage_id(),
                    receiver: receiver.clone(),
                    source,
                    call: InterfaceCall {
                        known: None,
                        view: *slots.views.get(target)?,
                        slot: slot as u32,
                    },
                },
                &method.signature,
            ));
        }
        selected
    }
}

pub(super) struct InterfaceLink<'a> {
    slots: InterfaceSlots,
    pending: Box<[PendingApplication]>,
    vtables: HashMap<&'a ModuleIdentity, Box<[u32]>>,
}

impl<'a> InterfaceLink<'a> {
    pub(super) fn new(
        module_facts: &'a [CompactModule],
        vtable_abis: &[Vec<VerifiedVTableAbi>],
        previous: Option<&StagedProgram>,
        functions: &SlotPlan,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut slots = InterfaceSlots::default();
        let mut applications = Vec::new();
        if let Some(base) = previous {
            applications.resize_with(base.image.interfaces.applications.len(), || None);
            for (key, &id) in &base.reload.interface_slots.views {
                poll(cancel)?;
                slots.views.insert(key.clone(), id);
            }
        }
        for view in module_facts.iter().flat_map(|m| &m.interfaces) {
            poll(cancel)?;
            let next = slots.views.len();
            if let Entry::Vacant(entry) = slots.views.entry(view.interface.clone()) {
                let id = u32::try_from(next).map_err(|_| LinkError::InterfaceSlotLimit)?;
                entry.insert(ViewId(id));
            }
        }
        let mut physical = Vec::with_capacity(module_facts.len());
        for module in module_facts {
            poll(cancel)?;
            let mut local = vec![None; module.vtables.len()];
            for (index, entry) in module.vtables.iter().enumerate() {
                poll(cancel)?;
                let Some(table) = entry.definition() else {
                    continue;
                };
                let key = InterfaceKey {
                    owner: module.identity.clone(),
                    access: table.access,
                    dispatch: table.into(),
                };
                let inherited = previous
                    .and_then(|base| base.reload.interface_slots.applications.get(&key).copied());
                let targets = table
                    .targets
                    .iter()
                    .map(|target| {
                        poll(cancel)?;
                        Ok(match *target {
                            CompactTarget::Function(id) => {
                                PendingTarget::Script(functions.target(id))
                            }
                            CompactTarget::Native(row) => PendingTarget::Native(row),
                        })
                    })
                    .collect::<Result<_, LinkError>>()?;
                let application = Application {
                    view: slots.views[&table.view],
                    ancestors: Box::default(),
                    targets,
                };
                let slot = reserve_application(
                    &mut applications,
                    PendingApplication { table: application },
                    inherited,
                )?;
                slots.applications.insert(key, slot);
                local[index] = Some(slot);
            }
            physical.push(local);
        }
        // A foreign operand relocates to its supplier's canonical application.
        // Alias count and order do not participate in lineage slot allocation.
        let mut vtables = HashMap::new();
        for (owner, (module, abis)) in module_facts.iter().zip(vtable_abis).enumerate() {
            poll(cancel)?;
            let local = abis
                .iter()
                .enumerate()
                .map(|(index, abi)| {
                    poll(cancel)?;
                    let (supplier, row) = abi
                        .supplier
                        .map_or((owner, index), |(module, row)| (module.index(), row));
                    let id = physical[supplier][row].expect("verified supplier interface table");
                    // Relocate only the physical supplier. A foreign alias
                    // selects this exact row through the same application ID.
                    if abi.supplier.is_none() {
                        let app = applications[id as usize].as_mut().expect("reserved table");
                        app.table.ancestors = abi
                            .ancestors
                            .iter()
                            .map(|&(supplier, row)| {
                                poll(cancel)?;
                                Ok(physical[supplier.index()][row].expect("verified ancestor"))
                            })
                            .collect::<Result<_, LinkError>>()?;
                    }
                    Ok(id)
                })
                .collect::<Result<Box<[_]>, LinkError>>()?;
            vtables.insert(&module.identity, local);
        }
        let pending = applications
            .into_iter()
            .enumerate()
            .map(|(slot, application)| {
                poll(cancel)?;
                application.ok_or(LinkError::IncompatibleInterface { slot: slot as u32 })
            })
            .collect::<Result<_, LinkError>>()?;
        Ok(Self {
            slots,
            pending,
            vtables,
        })
    }

    pub(super) fn table(&self, owner: &ModuleIdentity, index: u32) -> u32 {
        self.vtables[owner][index as usize]
    }

    pub(super) fn remember_view(
        &mut self,
        views: &mut Vec<Option<ViewId>>,
        slots: &[SlotType],
        register: u32,
    ) -> Result<(), LinkError> {
        if views.is_empty() {
            views.resize(slots.len(), None);
        }
        let index = register as usize;
        if views[index].is_none() {
            let TyKind::Trait(view) = slots[index].semantic_type().kind() else {
                unreachable!("verified interface view slot");
            };
            views[index] = Some(self.slots.views[view]);
        }
        Ok(())
    }

    pub(super) fn call(
        &mut self,
        contract: &Call,
        cancel: &CancellationToken,
    ) -> Result<InterfaceCall, LinkError> {
        poll(cancel)?;
        Ok(InterfaceCall {
            view: self.slots.views[&contract.interface],
            slot: contract.method_slot,
            known: None,
        })
    }

    /// Result adapters only need the reserved application IDs during Native
    /// admission. No table can become executable until every method is resolved.
    pub(super) fn resolve(
        &mut self,
        modules: &[CompactModule],
        admissions: &[Box<[NativeAdmission]>],
        previous: Option<&StagedProgram>,
        cancel: &CancellationToken,
    ) -> Result<InterfaceTables, LinkError> {
        let applications = mem::take(&mut self.pending)
            .into_vec()
            .into_iter()
            .enumerate()
            .map(|(slot, pending)| {
                poll(cancel)?;
                let Application {
                    view,
                    ancestors,
                    targets,
                } = pending.table;
                let targets = targets
                    .iter()
                    .map(|target| {
                        poll(cancel)?;
                        match *target {
                            PendingTarget::Script(target) => Ok(InterfaceTarget::Script(target)),
                            PendingTarget::Native(row) => {
                                let owner = row.owner.index();
                                let import = row.index as usize;
                                let source = match admissions[owner][import] {
                                    NativeAdmission::Ordinary(slot) => {
                                        return Ok(InterfaceTarget::Native(slot));
                                    }
                                    _ => NativeLinkFault::Unsupported,
                                };
                                Err(LinkError::NativeImport {
                                    declaration: modules[owner].native_imports[import]
                                        .instance
                                        .declaration
                                        .clone(),
                                    source,
                                })
                            }
                        }
                    })
                    .collect::<Result<Box<[_]>, _>>()?;
                if let Some(old) =
                    previous.and_then(|base| base.image.interfaces.applications.get(slot))
                    && (old.view != view || old.ancestors != ancestors || old.targets != targets)
                {
                    return Err(LinkError::IncompatibleInterface { slot: slot as u32 });
                }
                Ok(Application {
                    view,
                    ancestors,
                    targets,
                })
            })
            .collect::<Result<_, LinkError>>()?;
        Ok(InterfaceTables {
            applications,
            rows: Box::default(),
        })
    }

    pub(super) fn finish(self) -> InterfaceSlots {
        self.slots
    }
}

fn reserve_application(
    applications: &mut Vec<Option<PendingApplication>>,
    application: PendingApplication,
    old_slot: Option<u32>,
) -> Result<u32, LinkError> {
    if let Some(slot) = old_slot {
        if applications[slot as usize].is_some() {
            return Err(LinkError::IncompatibleInterface { slot });
        }
        applications[slot as usize] = Some(application);
        Ok(slot)
    } else {
        let slot = u32::try_from(applications.len()).map_err(|_| LinkError::InterfaceSlotLimit)?;
        applications
            .try_reserve(1)
            .map_err(|_| LinkError::Allocation("interface applications"))?;
        applications.push(Some(application));
        Ok(slot)
    }
}

fn binding(
    target: InterfaceTarget,
    active: &[ActiveSlot],
    projected: &mut [Option<JitBody>],
    next: &mut usize,
) -> usize {
    let missing = projected.len();
    let (wire, slot) = match target {
        InterfaceTarget::Script(ClosureTarget::Named(slot)) => {
            let binding = &active[slot.index()];
            if !binding.uniform_transport {
                return missing;
            }
            (binding.body, Some(slot.index() as u32))
        }
        InterfaceTarget::Script(ClosureTarget::Exact(body)) => (body, None),
        InterfaceTarget::Native(_) => return missing,
    };
    let Some(body) = &mut projected[wire.index() as usize] else {
        return missing;
    };
    match body.export_leaf {
        Some(LeafExport::Slot(index)) => index as usize,
        Some(LeafExport::Closure { .. }) => missing,
        None => {
            let slot = match slot {
                Some(slot) => slot,
                None => {
                    let Ok(index) = u32::try_from(*next) else {
                        return missing;
                    };
                    let Some(after) = next.checked_add(1) else {
                        return missing;
                    };
                    *next = after;
                    index
                }
            };
            body.export_leaf = Some(LeafExport::Slot(slot));
            slot as usize
        }
    }
}
