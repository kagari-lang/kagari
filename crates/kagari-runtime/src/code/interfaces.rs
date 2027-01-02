use super::{
    ClosureTarget, ExecPc, LinkError, PreparedFunc, Published, Revision, WireSlots,
    patch::{ChangedFacts, Dependency},
    poll,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    evidence::Dispatch,
    program::{
        CompactModule, CompactTarget,
        contract::{Call, Row, Table},
    },
    verify::VerifiedVTableAbi,
    word::Opcode,
};
use kagari_exec::{abi::representation::SlotType, ids::FunctionRef, jit::JitVmCtx};
use kagari_types::{
    callable::Signature,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use rpds::{HashTrieMapSync, VectorSync};
use std::{collections::HashSet, ffi::c_void, mem, ptr};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ViewId(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InterfaceTarget {
    Script(ClosureTarget),
    Native(u32),
}

#[derive(Debug)]
struct Application<T = InterfaceTarget> {
    view: ViewId,
    host_receiver: bool,
    // Stable application IDs in verified supplier ancestry order.
    ancestors: Box<[u32]>,
    targets: Box<[T]>,
}

#[derive(Clone, Copy)]
enum PendingTarget {
    Script(FunctionRef),
    Native(Row),
}

#[derive(Debug, Default)]
pub(crate) struct InterfaceTables {
    applications: VectorSync<Application>,
}

impl Revision {
    /// Lend the adopted application's immutable rows through native return.
    pub(crate) fn bind_method_rows(&self, context: &mut JitVmCtx) {
        context.method_rows = ptr::from_ref(&self.code.interfaces).cast();
        context.method_slot = Some(method_slot);
    }
}

/// Leaf lookup uses the same persistent rows as the VM. No actor state,
/// allocation or collection. The verified ancestry position is one-based.
unsafe extern "C" fn method_slot(
    rows: *const c_void,
    application: u32,
    ancestor: u32,
    ordinal: u32,
) -> usize {
    // SAFETY: bind_method_rows lends the adopted image's tables for this invocation.
    let tables = unsafe { &*rows.cast::<InterfaceTables>() };
    let mut app = &tables.applications[application as usize];
    if ancestor != 0 {
        app = &tables.applications[app.ancestors[ancestor as usize - 1] as usize];
    }
    // Only Runtime can validate the actor's Host lease at dispatch time.
    if app.host_receiver {
        return usize::MAX;
    }
    match app.targets[ordinal as usize] {
        InterfaceTarget::Script(ClosureTarget::Named(slot)) => slot.index(),
        InterfaceTarget::Script(ClosureTarget::Exact(_)) | InterfaceTarget::Native(_) => usize::MAX,
    }
}

impl PreparedFunc {
    pub(crate) fn receiver_view(&self, pc: u32) -> Option<ViewId> {
        let (_, op) = self.checked_instruction(pc as usize)?;
        if op.opcode() != Opcode::CallInterface {
            return None;
        }
        Some(
            self.interface_calls
                .get(op.extension().interface_contract() as usize)?
                .view,
        )
    }
}

impl InterfaceTables {
    pub(super) fn changed_receivers(
        &self,
        base: &Self,
        changes: &mut ChangedFacts,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        for i in base.applications.len()..self.applications.len() {
            poll(cancel)?;
            let application = &self.applications[i];
            changes
                .facts
                .insert(Dependency::Receivers(application.view));
            for &ancestor in &application.ancestors {
                poll(cancel)?;
                changes.facts.insert(Dependency::Receivers(
                    self.applications[ancestor as usize].view,
                ));
            }
        }
        Ok(())
    }

    pub(super) fn mark_leaves(
        &self,
        needed: &mut [bool],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        for application in &self.applications {
            poll(cancel)?;
            for target in &application.targets {
                poll(cancel)?;
                if let InterfaceTarget::Script(ClosureTarget::Named(slot)) = target {
                    needed[slot.index()] = true;
                }
            }
        }
        Ok(())
    }

    /// Resolve through the same box view and witness as ordinary selection.
    /// Native providers always use the general path.
    pub(super) fn bind_script(&self, caller: &mut PreparedFunc, pc: ExecPc, application: u32) {
        let op = *caller.record(pc);
        let source = caller.interface_view(op.a());
        let call = &mut caller.interface_calls[op.extension().interface_contract() as usize];
        if call.known.is_none()
            && let Some(InterfaceTarget::Script(ClosureTarget::Named(slot))) =
                self.method(application, source, *call)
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
#[derive(Debug, Clone, Default)]
pub(super) struct InterfaceSlots {
    applications: HashTrieMapSync<InterfaceKey, u32>,
    views: HashTrieMapSync<NominalTy, ViewId>,
}

impl Published {
    pub(crate) fn reflected_interface(&self, ty: &Ty) -> bool {
        let TyKind::Trait(interface) = ty.kind() else {
            return false;
        };
        self.reload.catalog.public_view(interface).is_some()
    }

    pub(crate) fn reflected_interface_method(
        &self,
        receiver: &Ty,
        name: &str,
    ) -> Option<(ReflectedInterfaceCall, &Signature)> {
        let TyKind::Trait(interface) = receiver.kind() else {
            return None;
        };
        self.reload.catalog.public_view(interface)?;
        let slots = &self.reload.interface_slots;
        let source = *slots.views.get(interface)?;
        let mut selected = None;
        let mut pending = vec![interface];
        let mut seen = HashSet::new();
        while let Some(target) = pending.pop() {
            if !seen.insert(target) {
                continue;
            }
            let view = self.reload.catalog.view(target)?;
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
                    lineage: self.revision.code.lineage_id(),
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
    prefix: VectorSync<Application>,
    pending: Vec<Application<PendingTarget>>,
    vtables: Vec<Box<[u32]>>,
}

impl InterfaceLink {
    pub(super) fn new(
        module_facts: &[CompactModule],
        vtable_abis: &[Vec<VerifiedVTableAbi>],
        functions: &WireSlots,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        Self::prepare(
            module_facts,
            vtable_abis,
            functions,
            Reservations::default(),
            cancel,
        )
    }

    /// P3 cannot replace an installed application. Share both the executable
    /// prefix and its stable lookup keys through the immutable directory roots.
    pub(super) fn patch(
        module_facts: &[CompactModule],
        vtable_abis: &[Vec<VerifiedVTableAbi>],
        base: &Published,
        functions: &WireSlots,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let reservations = Reservations {
            slots: base.reload.interface_slots.clone(),
            prefix: base.revision.code.interfaces.applications.clone(),
            ..Default::default()
        };
        Self::prepare(module_facts, vtable_abis, functions, reservations, cancel)
    }

    fn prepare(
        module_facts: &[CompactModule],
        vtable_abis: &[Vec<VerifiedVTableAbi>],
        functions: &WireSlots,
        mut reservations: Reservations,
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
            prefix,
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
                    && let Some(index) = (id as usize).checked_sub(prefix.len())
                {
                    let app = &mut pending[index];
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
            prefix,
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
        admissions: &[Box<[u32]>],
        cancel: &CancellationToken,
    ) -> Result<InterfaceTables, LinkError> {
        poll(cancel)?;
        let mut applications = mem::take(&mut self.prefix);
        for pending in mem::take(&mut self.pending) {
            poll(cancel)?;
            let Application {
                view,
                host_receiver,
                ancestors,
                targets,
            } = pending;
            let targets = map_rows(&targets, cancel, |_, target| match *target {
                PendingTarget::Script(slot) => {
                    Ok(InterfaceTarget::Script(ClosureTarget::Named(slot)))
                }
                PendingTarget::Native(row) => Ok(InterfaceTarget::Native(
                    admissions[row.owner.index()][row.index as usize],
                )),
            })?;
            applications.push_back_mut(Application {
                view,
                host_receiver,
                ancestors,
                targets,
            });
        }
        Ok(InterfaceTables { applications })
    }

    pub(super) fn finish(self) -> InterfaceSlots {
        self.slots
    }
}

// The absolute slot of pending[i] is prefix.len() + i.
#[derive(Default)]
struct Reservations {
    prefix: VectorSync<Application>,
    slots: InterfaceSlots,
    pending: Vec<Application<PendingTarget>>,
}

impl Reservations {
    fn view(&mut self, view: &NominalTy) -> Result<(), LinkError> {
        if self.slots.views.contains_key(view) {
            return Ok(());
        }
        let id = next_id(self.slots.views.size())?;
        self.slots.views.insert_mut(view.clone(), ViewId(id));
        Ok(())
    }

    fn application(
        &mut self,
        owner: &ModuleIdentity,
        table: &Table,
        functions: &WireSlots,
        cancel: &CancellationToken,
    ) -> Result<u32, LinkError> {
        let key = InterfaceKey {
            owner: owner.clone(),
            access: table.access,
            dispatch: table.into(),
        };
        // Installed references carry only their key. A new zero-method table
        // must still get a distinct ID and its own ancestry.
        let first = self.prefix.len();
        if let Some(&slot) = self.slots.applications.get(&key) {
            if (slot as usize) < first {
                return Ok(slot);
            }
            return Err(LinkError::IncompatibleInterface { slot });
        }
        let slot = next_id(self.slots.applications.size())?;
        self.pending
            .try_reserve(1)
            .map_err(|_| LinkError::Allocation("interface applications"))?;
        self.slots.applications.insert_mut(key, slot);
        let targets = map_rows(&table.targets, cancel, |_, target| {
            Ok(match *target {
                // L4 requires ordinary script functions. A persistent table
                // must never retain an installation-local body ordinal.
                CompactTarget::Function(id) => {
                    PendingTarget::Script(functions[id.index()].expect("verified ordinary method"))
                }
                CompactTarget::Native(row) => PendingTarget::Native(row),
            })
        })?;
        self.pending.push(Application {
            view: self.slots.views[&table.view],
            host_receiver: matches!(table.receiver.kind(), TyKind::Host(_)),
            ancestors: Box::default(),
            targets,
        });
        Ok(slot)
    }
}

fn next_id(count: usize) -> Result<u32, LinkError> {
    count.checked_add(1).ok_or(LinkError::InterfaceSlotLimit)?;
    u32::try_from(count).map_err(|_| LinkError::InterfaceSlotLimit)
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
