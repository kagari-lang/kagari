use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    iter, mem,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_bytecode::{
    program::{CompactFunction, CompactModule, CompactTarget},
    verify::VerifiedVTableAbi,
};
use kagari_exec::{
    abi::representation::SlotType,
    call_contracts::interface::InterfaceCallContract,
    declarations::TraitDef,
    decode_limits::MAX_TABLE_RECORDS,
    exec_types::{
        InterfaceTableApplication, PublicItem,
        named::correspondence::normalization::{DefinitionNormalization, NormalizeDefinitions},
        trait_contract,
    },
    jit::{JitBody, LeafExport},
};
use kagari_types::{
    callable::Signature,
    ty::{NominalTy, Ty, TyKind, substitution::TypeTransformError},
};

use crate::native::binding::NativeLinkFault;

use super::{
    ActiveSlot, BodyIndex, ClosureTarget, ExecPc, LinkError, PreparedFunc, SlotPlan, StagedProgram,
    native::NativeAdmission, poll, reload::ReloadPlan,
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
    owner: usize,
    table: Application<PendingTarget>,
}

#[derive(Clone, Copy)]
enum PendingTarget {
    Script(ClosureTarget),
    Native(u16),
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
        let mut rows = Vec::with_capacity(self.applications.len());
        let mut offset = self.applications.len();
        for app in &self.applications {
            poll(cancel)?;
            let base = offset + app.ancestors.len();
            rows.push(base);
            offset = base + app.targets.len();
        }
        rows.reserve_exact(offset - rows.len());
        let mut next = active.len() as u32;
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
    application: InterfaceTableApplication,
    trait_type: Ty,
    receiver: Ty,
}

impl NormalizeDefinitions for InterfaceKey {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            application: self.application.normalize_definitions(mapper)?,
            trait_type: self.trait_type.normalize_definitions(mapper)?,
            receiver: self.receiver.normalize_definitions(mapper)?,
        })
    }
}

/// Both IDs are lineage-local and append-only. Retained frames keep relocated
/// views even if no current call site uses them. Boxes retain an application ID.
#[derive(Debug, Default)]
pub(super) struct InterfaceSlots {
    applications: HashMap<InterfaceKey, u32>,
    views: HashMap<NominalTy, View>,
    method_count: usize,
}

#[derive(Clone, Debug)]
struct View {
    id: ViewId,
    // Reflection uses the exact ordered parent types already checked at
    // admission. An observed call can precede the first materialized table.
    parents: Option<Box<[Ty]>>,
    // One erased ABI per exact view/ordinal, including observed call sites with
    // no materialized table yet. Never consulted by the VM.
    methods: HashMap<u32, Signature>,
}

impl View {
    fn bind_parents<'a>(
        &mut self,
        parents: impl ExactSizeIterator<Item = &'a Ty>,
        slot: u32,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        if let Some(previous) = &self.parents {
            if previous.len() != parents.len() {
                return Err(LinkError::IncompatibleInterface { slot });
            }
            for (expected, actual) in previous.iter().zip(parents) {
                poll(cancel)?;
                if expected != actual {
                    return Err(LinkError::IncompatibleInterface { slot });
                }
            }
        } else {
            let mut applied = Vec::with_capacity(parents.len());
            for parent in parents {
                poll(cancel)?;
                applied.push(parent.clone());
            }
            self.parents = Some(applied.into_boxed_slice());
        }
        Ok(())
    }
}

impl InterfaceSlots {
    fn view(&mut self, nominal: &NominalTy) -> Result<&mut View, LinkError> {
        let next = self.views.len();
        match self.views.entry(nominal.clone()) {
            Entry::Occupied(view) => Ok(view.into_mut()),
            Entry::Vacant(view) if next < MAX_TABLE_RECORDS => Ok(view.insert(View {
                id: ViewId(next as u32),
                parents: None,
                methods: HashMap::new(),
            })),
            _ => Err(LinkError::InterfaceSlotLimit),
        }
    }

    fn method(
        &mut self,
        nominal: &NominalTy,
        slot: u32,
        params: &[Ty],
        result: &Ty,
    ) -> Result<ViewId, LinkError> {
        let count = self.method_count;
        let view = self.view(nominal)?;
        let id = view.id;
        if let Some(signature) = view.methods.get(&slot) {
            if signature.params != params || &signature.result != result {
                return Err(LinkError::InterfaceSignature { slot });
            }
        } else {
            if count == MAX_TABLE_RECORDS {
                return Err(LinkError::InterfaceSlotLimit);
            }
            view.methods.insert(
                slot,
                Signature {
                    params: params.to_vec(),
                    result: result.clone(),
                },
            );
            self.method_count += 1;
        }
        Ok(id)
    }
}

impl DefinitionReferences for InterfaceSlots {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        for key in self.applications.keys() {
            key.application.visit_definition_ids(visit, cancel)?;
            key.trait_type.visit_definition_ids(visit, cancel)?;
            key.receiver.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl StagedProgram {
    pub(crate) fn reflected_interface(&self, ty: &Ty) -> bool {
        let TyKind::Trait(interface) = ty.kind() else {
            return false;
        };
        self.public_trait(&interface.declaration).is_some()
            && self.reload.interface_slots.views.contains_key(interface)
    }

    pub(crate) fn reflected_interface_method(
        &self,
        receiver: &Ty,
        name: &str,
    ) -> Option<(ReflectedInterfaceCall, &Signature)> {
        let TyKind::Trait(interface) = receiver.kind() else {
            return None;
        };
        self.public_trait(&interface.declaration)?;
        let slots = &self.reload.interface_slots;
        let view = slots.views.get(interface)?;
        let source = view.id;
        let mut selected = None;
        for target in iter::once(receiver).chain(view.parents.as_deref()?) {
            let TyKind::Trait(target) = target.kind() else {
                return None;
            };
            let Some(trait_def) = self.public_trait(&target.declaration) else {
                continue;
            };
            let Some((slot, method)) = trait_def
                .methods
                .iter()
                .enumerate()
                .find(|(_, method)| method.signature.name == name)
            else {
                continue;
            };
            if selected.is_some()
                || !method.signature.generic_params.is_empty()
                || !method.signature.params.first().is_some_and(|param| {
                    param.name == "self" && param.ty == Ty::self_type(target.declaration.clone())
                })
            {
                return None;
            }
            let slot = u32::try_from(slot).ok()?;
            let view = slots.views.get(target)?;
            let signature = view.methods.get(&slot)?;
            selected = Some((
                ReflectedInterfaceCall {
                    lineage: self.image.code.lineage_id(),
                    receiver: receiver.clone(),
                    source,
                    call: InterfaceCall {
                        known: None,
                        view: view.id,
                        slot,
                    },
                },
                signature,
            ));
        }
        selected
    }

    fn public_trait(&self, declaration: &DefinitionId) -> Option<&TraitDef> {
        let contract = self.reload.facts.module_contract(declaration.module())?;
        trait_contract(
            declaration.module(),
            &contract.public_items,
            &[],
            declaration,
        )
    }
}

pub(super) struct InterfaceLink<'a> {
    slots: InterfaceSlots,
    pending: Box<[PendingApplication]>,
    vtables: HashMap<&'a ModuleIdentity, Box<[u32]>>,
    traits: HashMap<(&'a ModuleIdentity, &'a str), &'a TraitDef>,
}

impl<'a> InterfaceLink<'a> {
    pub(super) fn new(
        module_facts: &'a [CompactModule],
        bodies: &[CompactFunction],
        vtable_abis: &[Vec<VerifiedVTableAbi>],
        previous: Option<&StagedProgram>,
        plan: Option<&ReloadPlan>,
        functions: &SlotPlan,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut slots = InterfaceSlots::default();
        let mut applications = Vec::new();
        let mut inherited = HashMap::new();
        if let Some((base, plan)) = previous.zip(plan) {
            applications.resize_with(base.image.interfaces.applications.len(), || None);
            let old = &base.reload.interface_slots;
            for (key, &slot) in &old.applications {
                poll(cancel)?;
                if inherited
                    .insert(plan.previous.normalize(key, cancel)?, slot)
                    .is_some()
                {
                    return Err(LinkError::IncompatibleInterface { slot });
                }
            }
            // Closed views and erased signatures contain nominal declaration
            // IDs, not relocatable implementation or callable occurrences.
            for (key, view) in &old.views {
                poll(cancel)?;
                slots.views.insert(key.clone(), view.clone());
            }
            slots.method_count = old.method_count;
        }
        let mut physical = Vec::with_capacity(module_facts.len());
        let mut traits = HashMap::new();
        let mut receivers = HashSet::new();
        for (owner, (module, abis)) in module_facts.iter().zip(vtable_abis).enumerate() {
            poll(cancel)?;
            let mut local = vec![None; module.vtables.len()];
            for item in &module.contract.public_items {
                poll(cancel)?;
                if let PublicItem::Trait(abi) = item {
                    traits.insert((&module.identity, abi.name.as_str()), abi);
                }
            }
            for record in &module.contract.trait_contracts {
                poll(cancel)?;
                traits.insert((&module.identity, record.abi.name.as_str()), &record.abi);
            }
            for (index, (table, abi)) in module.vtables.iter().zip(abis).enumerate() {
                poll(cancel)?;
                if abi.supplier.is_some() {
                    continue;
                }
                let TyKind::Trait(view) = abi.interface.kind() else {
                    unreachable!("verified interface declaration");
                };
                let view_id = slots.view(view)?.id;
                let application = Application {
                    view: view_id,
                    ancestors: Box::default(),
                    targets: table
                        .targets
                        .iter()
                        .enumerate()
                        .map(|(slot, target)| {
                            poll(cancel)?;
                            let (signature, target) = match *target {
                                CompactTarget::Function(wire) => (
                                    &bodies[wire.index()].signature,
                                    PendingTarget::Script(functions.target(wire)),
                                ),
                                CompactTarget::Native(index) => (
                                    &module.native_imports[index as usize].signature,
                                    PendingTarget::Native(index),
                                ),
                            };
                            slots.method(
                                view,
                                slot as u32,
                                &signature.params[1..],
                                &signature.result,
                            )?;
                            Ok(target)
                        })
                        .collect::<Result<_, LinkError>>()?,
                };
                let key = InterfaceKey {
                    application: table.application.clone(),
                    trait_type: abi.interface.clone(),
                    receiver: abi.receiver.clone(),
                };
                let old_slot = if let Some(plan) = plan {
                    inherited
                        .get(&plan.candidate.normalize(&key, cancel)?)
                        .copied()
                } else {
                    None
                };
                let slot = reserve_application(
                    &mut applications,
                    PendingApplication {
                        owner,
                        table: application,
                    },
                    old_slot,
                )?;
                slots.view(view)?.bind_parents(
                    abi.ancestors
                        .iter()
                        .map(|&index| &abis[index as usize].interface),
                    slot,
                    cancel,
                )?;
                // Generated Hash bridges have module-local receivers.
                let bridge = table
                    .application
                    .key
                    .is_bridge()
                    .then_some(&module.identity);
                if !receivers.insert((view_id.0, &abi.receiver, bridge))
                    || slots.applications.insert(key, slot).is_some()
                {
                    return Err(LinkError::IncompatibleInterface { slot });
                }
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
                            .map(|&ancestor| {
                                poll(cancel)?;
                                Ok(physical[owner][ancestor as usize].expect("verified ancestor"))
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
            traits,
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
            views[index] = Some(self.slots.view(view)?.id);
        }
        Ok(())
    }

    pub(super) fn call(
        &mut self,
        contract: &InterfaceCallContract,
        cancel: &CancellationToken,
    ) -> Result<InterfaceCall, LinkError> {
        let abi = self
            .trait_abi(&contract.interface.declaration)
            .expect("verified trait identity");
        let signature = match contract.signature(abi, cancel) {
            Err(TypeTransformError::Cancelled) => return Err(LinkError::Cancelled),
            signature => signature.expect("verified interface call signature"),
        };
        let slot = contract.method_slot;
        let view = self.slots.method(
            &contract.interface,
            slot,
            &signature.params[1..],
            &signature.result,
        )?;
        Ok(InterfaceCall {
            view,
            slot,
            known: None,
        })
    }

    fn trait_abi(&self, declaration: &DefinitionId) -> Option<&'a TraitDef> {
        self.traits
            .get(&(declaration.module(), declaration.name()?))
            .copied()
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
                let owner = pending.owner;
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
                            PendingTarget::Native(index) => {
                                let import = index as usize;
                                let source = match admissions[owner][import] {
                                    NativeAdmission::Ordinary(slot) => {
                                        return Ok(InterfaceTarget::Native(slot));
                                    }
                                    NativeAdmission::Unavailable(source) => source,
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
        if applications.len() == MAX_TABLE_RECORDS {
            return Err(LinkError::InterfaceSlotLimit);
        }
        let slot = applications.len() as u32;
        applications.push(Some(application));
        Ok(slot)
    }
}

fn binding(
    target: InterfaceTarget,
    active: &[ActiveSlot],
    projected: &mut [Option<JitBody>],
    next: &mut u32,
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
            let slot = slot.unwrap_or_else(|| {
                let index = *next;
                *next += 1;
                index
            });
            body.export_leaf = Some(LeafExport::Slot(slot));
            slot as usize
        }
    }
}
