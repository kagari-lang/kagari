use super::{
    ActiveSlot, ClosureTarget, ExecPc, LinkError, PreparedFunc, SlotPlan, StagedProgram,
    native::NativeAdmission, poll,
};
use crate::native::binding::NativeLinkFault;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    evidence::Dispatch,
    program::{
        CompactModule, CompactTarget,
        contract::{Call, Row, Table},
    },
    verify::VerifiedVTableAbi,
};
use kagari_exec::{
    abi::representation::SlotType,
    ids::FunctionRef,
    jit::{JitBody, LeafExport},
};
use kagari_types::{
    callable::Signature,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::{
    collections::{HashMap, HashSet},
    mem,
};

#[cfg(test)]
mod tests;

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
    slot: FunctionRef,
}

impl InterfaceCall {
    /// A constructor proves a stable method slot. The current dispatch
    /// still chooses the implementation when the call is admitted.
    #[inline]
    pub(crate) fn known(self, pc: ExecPc, application: u32) -> Option<FunctionRef> {
        let known = self.known?;
        (known.pc == pc && known.application == application).then_some(known.slot)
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
            && let Some(InterfaceTarget::Script(ClosureTarget::Named(slot))) =
                self.method(application, source, *call)
            && slot.index() < slots.len()
        {
            call.known = Some(KnownMethod {
                pc,
                application,
                slot,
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

pub(super) struct InterfaceLink {
    slots: InterfaceSlots,
    pending: Vec<Option<Application<PendingTarget>>>,
    vtables: Vec<Box<[u32]>>,
}

impl InterfaceLink {
    pub(super) fn new(
        module_facts: &[CompactModule],
        vtable_abis: &[Vec<VerifiedVTableAbi>],
        previous: Option<&StagedProgram>,
        functions: &SlotPlan,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut reservations = Reservations::default();
        if let Some(base) = previous {
            let inherited = &base.reload.interface_slots;
            reservations.inherited = Some(inherited);
            reservations.next_view = inherited.views.len();
            let count = base.image.interfaces.applications.len();
            reservations
                .pending
                .try_reserve_exact(count)
                .map_err(|_| LinkError::Allocation("interface applications"))?;
            reservations.pending.resize_with(count, || None);
            reservations
                .slots
                .views
                .try_reserve(inherited.views.len())
                .map_err(|_| LinkError::Allocation("interface views"))?;
            for (key, &id) in &inherited.views {
                poll(cancel)?;
                reservations.slots.views.insert(key.clone(), id);
            }
        }
        let link = Self::prepare(module_facts, vtable_abis, functions, reservations, cancel)?;
        // A complete successor must cover every inherited application
        // before its Native adapters are admitted. New slots are dense.
        if link.slots.applications.len() != link.pending.len() {
            for (slot, pending) in link.pending.iter().enumerate() {
                poll(cancel)?;
                if pending.is_none() {
                    return Err(LinkError::IncompatibleInterface { slot: slot as u32 });
                }
            }
        }
        Ok(link)
    }

    /// P3 cannot replace an installed application. The existing prefix is
    /// addressed through its lineage keys and never copied into the draft.
    #[cfg(test)]
    pub(super) fn patch(
        module_facts: &[CompactModule],
        vtable_abis: &[Vec<VerifiedVTableAbi>],
        base: &StagedProgram,
        functions: &SlotPlan,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let inherited = &base.reload.interface_slots;
        let reservations = Reservations {
            inherited: Some(inherited),
            first: base.image.interfaces.applications.len(),
            next_view: inherited.views.len(),
            ..Default::default()
        };
        Self::prepare(module_facts, vtable_abis, functions, reservations, cancel)
    }

    fn prepare(
        module_facts: &[CompactModule],
        vtable_abis: &[Vec<VerifiedVTableAbi>],
        functions: &SlotPlan,
        mut reservations: Reservations<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        poll(cancel)?;
        let mut physical = Vec::new();
        physical
            .try_reserve_exact(module_facts.len())
            .map_err(|_| LinkError::Allocation("interface suppliers"))?;
        for module in module_facts {
            poll(cancel)?;
            for view in &module.interfaces {
                poll(cancel)?;
                reservations.view(&view.interface)?;
            }
        }
        for module in module_facts {
            poll(cancel)?;
            let mut local = Vec::new();
            local
                .try_reserve_exact(module.vtables.len())
                .map_err(|_| LinkError::Allocation("interface operands"))?;
            for entry in &module.vtables {
                poll(cancel)?;
                local.push(match entry.definition() {
                    Some(table) => Some(reservations.application(
                        &module.identity,
                        table,
                        functions,
                        cancel,
                    )?),
                    None => None,
                });
            }
            physical.push(local);
        }
        let Reservations {
            slots,
            mut pending,
            first,
            ..
        } = reservations;
        // A foreign operand relocates to its supplier's canonical application.
        // Alias count and order do not participate in lineage slot allocation.
        let mut vtables = Vec::new();
        vtables
            .try_reserve(module_facts.len())
            .map_err(|_| LinkError::Allocation("interface operands"))?;
        for (owner, abis) in vtable_abis.iter().enumerate() {
            poll(cancel)?;
            let local = map_rows(abis, cancel, |index, abi| {
                let (supplier, row) = abi
                    .supplier
                    .map_or((owner, index), |(module, row)| (module.index(), row));
                let id = physical[supplier][row].expect("verified supplier interface table");
                // Only a supplied definition owns new ancestry. Ancestor
                // addresses are absolute even when the parent is installed.
                if abi.supplier.is_none()
                    && let Some(index) = (id as usize).checked_sub(first)
                {
                    let app = pending[index].as_mut().expect("reserved table");
                    app.ancestors = map_rows(&abi.ancestors, cancel, |_, &(supplier, row)| {
                        Ok(physical[supplier.index()][row].expect("verified ancestor"))
                    })?;
                }
                Ok(id)
            })?;
            vtables.push(local);
        }
        Ok(Self {
            slots,
            pending,
            vtables,
        })
    }

    pub(super) fn table(&self, owner: usize, index: u32) -> u32 {
        self.vtables[owner][index as usize]
    }

    pub(super) fn remember_view(
        &mut self,
        views: &mut Vec<Option<ViewId>>,
        slots: &[SlotType],
        register: u32,
    ) -> Result<(), LinkError> {
        if views.is_empty() {
            views
                .try_reserve_exact(slots.len())
                .map_err(|_| LinkError::Allocation("interface operand views"))?;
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
        poll(cancel)?;
        let mut applications = Vec::new();
        applications
            .try_reserve_exact(self.pending.len())
            .map_err(|_| LinkError::Allocation("resolved interface applications"))?;
        for (slot, pending) in mem::take(&mut self.pending).into_iter().enumerate() {
            poll(cancel)?;
            let Application {
                view,
                ancestors,
                targets,
            } = pending.expect("reserved interface application");
            let targets = map_rows(&targets, cancel, |_, target| match *target {
                PendingTarget::Script(target) => Ok(InterfaceTarget::Script(target)),
                PendingTarget::Native(row) => {
                    let owner = row.owner.index();
                    let import = row.index as usize;
                    match admissions[owner][import] {
                        NativeAdmission::Ordinary(slot) => Ok(InterfaceTarget::Native(slot)),
                        _ => Err(LinkError::NativeImport {
                            declaration: modules[owner].native_imports[import]
                                .instance
                                .declaration
                                .clone(),
                            source: NativeLinkFault::Unsupported,
                        }),
                    }
                }
            })?;
            if let Some(old) =
                previous.and_then(|base| base.image.interfaces.applications.get(slot))
                && (old.view != view || old.ancestors != ancestors || old.targets != targets)
            {
                return Err(LinkError::IncompatibleInterface { slot: slot as u32 });
            }
            applications.push(Application {
                view,
                ancestors,
                targets,
            });
        }
        Ok(InterfaceTables {
            applications: applications.into_boxed_slice(),
            rows: Box::default(),
        })
    }

    /// Only the append range is pending. Its absolute references become
    /// addressable when publication installs it after the existing prefix.
    #[cfg(test)]
    pub(super) fn resolve_patch(
        &mut self,
        modules: &[CompactModule],
        admissions: &[Box<[NativeAdmission]>],
        cancel: &CancellationToken,
    ) -> Result<InterfaceTables, LinkError> {
        self.resolve(modules, admissions, None, cancel)
    }

    pub(super) fn finish(self) -> InterfaceSlots {
        self.slots
    }
}

// The absolute slot of pending[i] is first + i. Complete products start at
// zero and must fill every inherited slot. A patch starts after the prefix.
#[derive(Default)]
struct Reservations<'a> {
    inherited: Option<&'a InterfaceSlots>,
    first: usize,
    next_view: usize,
    slots: InterfaceSlots,
    pending: Vec<Option<Application<PendingTarget>>>,
}

impl Reservations<'_> {
    fn view(&mut self, view: &NominalTy) -> Result<(), LinkError> {
        if self.slots.views.contains_key(view) {
            return Ok(());
        }
        let id = match self.inherited.and_then(|slots| slots.views.get(view)) {
            Some(&id) => id,
            None => {
                let id =
                    u32::try_from(self.next_view).map_err(|_| LinkError::InterfaceSlotLimit)?;
                self.next_view = self
                    .next_view
                    .checked_add(1)
                    .ok_or(LinkError::InterfaceSlotLimit)?;
                ViewId(id)
            }
        };
        self.slots
            .views
            .try_reserve(1)
            .map_err(|_| LinkError::Allocation("interface views"))?;
        self.slots.views.insert(view.clone(), id);
        Ok(())
    }

    fn application(
        &mut self,
        owner: &ModuleIdentity,
        table: &Table,
        functions: &SlotPlan,
        cancel: &CancellationToken,
    ) -> Result<u32, LinkError> {
        let key = InterfaceKey {
            owner: owner.clone(),
            access: table.access,
            dispatch: table.into(),
        };
        let slot = match self
            .inherited
            .and_then(|slots| slots.applications.get(&key))
        {
            Some(&id) => id,
            None => {
                let id = self
                    .first
                    .checked_add(self.pending.len())
                    .and_then(|id| u32::try_from(id).ok())
                    .ok_or(LinkError::InterfaceSlotLimit)?;
                self.pending
                    .try_reserve(1)
                    .map_err(|_| LinkError::Allocation("interface applications"))?;
                self.pending.push(None);
                id
            }
        };
        self.slots
            .applications
            .try_reserve(1)
            .map_err(|_| LinkError::Allocation("interface keys"))?;
        if self.slots.applications.insert(key, slot).is_some() {
            return Err(LinkError::IncompatibleInterface { slot });
        }
        // Installed references carry the key only, even for views with
        // nonempty method lists. A new zero-method table still needs an ID.
        if let Some(index) = (slot as usize).checked_sub(self.first) {
            let targets = map_rows(&table.targets, cancel, |_, target| {
                Ok(match *target {
                    CompactTarget::Function(id) => PendingTarget::Script(functions.target(id)),
                    CompactTarget::Native(row) => PendingTarget::Native(row),
                })
            })?;
            self.pending[index] = Some(Application {
                view: self.slots.views[&table.view],
                ancestors: Box::default(),
                targets,
            });
        }
        Ok(slot)
    }
}

fn map_rows<T, U>(
    rows: &[T],
    cancel: &CancellationToken,
    mut resolve: impl FnMut(usize, &T) -> Result<U, LinkError>,
) -> Result<Box<[U]>, LinkError> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(rows.len())
        .map_err(|_| LinkError::Allocation("interface rows"))?;
    for (index, row) in rows.iter().enumerate() {
        poll(cancel)?;
        result.push(resolve(index, row)?);
    }
    Ok(result.into_boxed_slice())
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
