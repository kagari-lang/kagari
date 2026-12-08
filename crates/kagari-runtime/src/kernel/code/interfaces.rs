use std::{
    collections::{HashMap, hash_map::Entry},
    mem,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_bytecode::compact::{
    program::{CompactFunction, CompactModule, CompactTarget, SlotType},
    verify::VerifiedVTableAbi,
};
use kagari_exec::{
    call_contracts::interface::InterfaceCallContract,
    declarations::TraitDef,
    decode_limits::MAX_TABLE_RECORDS,
    exec_types::{
        InterfaceTableApplication, PublicItem,
        named::correspondence::normalization::{DefinitionNormalization, NormalizeDefinitions},
        trait_contract,
    },
};
use kagari_types::{
    callable::Signature,
    ty::{
        NominalTy, Ty, TyKind, inheritance::interface_upcast_targets,
        substitution::TypeTransformError,
    },
};

use crate::kernel::native::binding::NativeLinkFault;

use super::{
    ClosureTarget, LinkError, SlotPlan, StagedProgram, native::NativeAdmission, poll,
    reload::ReloadPlan,
};

#[derive(Clone, Copy, Debug)]
pub(in crate::kernel) struct InterfaceCall {
    view: ViewId,
    slot: u32,
}

/// An existing linked interface call selected from declared public metadata.
pub(in crate::kernel) struct ReflectedInterfaceCall {
    pub(in crate::kernel) lineage: u64,
    pub(in crate::kernel) receiver: Ty,
    pub(in crate::kernel) source: ViewId,
    pub(in crate::kernel) call: InterfaceCall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::kernel) struct ViewId(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::kernel) enum InterfaceTarget {
    Script(ClosureTarget),
    Native(u32),
}

#[derive(Debug)]
struct Application<T = InterfaceTarget> {
    view: ViewId,
    receiver: u32,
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

type ViewApplications = Box<[(u32, u32)]>;

#[derive(Debug, Default)]
pub(in crate::kernel) struct InterfaceTables {
    applications: Box<[Application]>,
    // Sorted by exact (image-local) receiver ID within each lineage-stable view.
    // Only an independently verified upcast site may select another view.
    views: Box<[ViewApplications]>,
}

impl InterfaceTables {
    pub(in crate::kernel) fn select_view(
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
        let view = self.views.get(target.0 as usize)?;
        let index = view
            .binary_search_by_key(&boxed.receiver, |&(receiver, _)| receiver)
            .ok()?;
        Some(view[index].1)
    }

    pub(in crate::kernel) fn method(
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
    // One erased ABI per exact view/ordinal, including observed call sites with
    // no materialized table yet. Never consulted by the VM.
    methods: HashMap<u32, Signature>,
}

impl InterfaceSlots {
    fn view(&mut self, nominal: &NominalTy) -> Result<&mut View, LinkError> {
        let next = self.views.len();
        match self.views.entry(nominal.clone()) {
            Entry::Occupied(view) => Ok(view.into_mut()),
            Entry::Vacant(view) if next < MAX_TABLE_RECORDS => Ok(view.insert(View {
                id: ViewId(next as u32),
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
    pub(in crate::kernel) fn reflected_interface(&self, ty: &Ty) -> bool {
        let TyKind::Trait(interface) = ty.kind() else {
            return false;
        };
        self.public_trait(&interface.declaration).is_some()
            && self.reload.interface_slots.views.contains_key(interface)
    }

    pub(in crate::kernel) fn reflected_interface_method(
        &self,
        receiver: &Ty,
        name: &str,
    ) -> Option<(ReflectedInterfaceCall, &Signature)> {
        let TyKind::Trait(interface) = receiver.kind() else {
            return None;
        };
        self.public_trait(&interface.declaration)?;
        let slots = &self.reload.interface_slots;
        let source = slots.views.get(interface)?.id;
        let cancel = CancellationToken::default();
        let self_type = Ty::self_type(interface.declaration.clone());
        let targets = interface_upcast_targets(interface, &self_type, &cancel, &|id| {
            let contract = self.reload.facts.module_contract(id.module())?;
            trait_contract(
                id.module(),
                &contract.public_items,
                &contract.trait_contracts,
                id,
            )
            .map(TraitDef::ancestry)
        })
        .ok()?;
        let mut selected = None;
        for target in targets {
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
            let view = slots.views.get(&target)?;
            let signature = view.methods.get(&slot)?;
            selected = Some((
                ReflectedInterfaceCall {
                    lineage: self.image.code.lineage_id(),
                    receiver: receiver.clone(),
                    source,
                    call: InterfaceCall {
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
    views: Box<[ViewApplications]>,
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
        let mut receivers = HashMap::new();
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
                let receiver = receivers.len() as u32;
                let application = Application {
                    view: slots.view(view)?.id,
                    // Intrinsic Hash views have no ancestors. Keep each module's
                    // exact generated helper even when another module boxes this type.
                    receiver: *receivers
                        .entry((
                            &abi.receiver,
                            table
                                .application
                                .key
                                .is_bridge()
                                .then_some(&module.identity),
                        ))
                        .or_insert(receiver),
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
                if slots.applications.insert(key, slot).is_some() {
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
                    Ok(physical[supplier][row].expect("verified supplier interface table"))
                })
                .collect::<Result<Box<[_]>, LinkError>>()?;
            vtables.insert(&module.identity, local);
        }
        let mut views = vec![Vec::new(); slots.views.len()];
        let applications = applications
            .into_iter()
            .enumerate()
            .map(|(slot, application)| {
                poll(cancel)?;
                let application =
                    application.ok_or(LinkError::IncompatibleInterface { slot: slot as u32 })?;
                views[application.table.view.0 as usize]
                    .push((application.table.receiver, slot as u32));
                Ok(application)
            })
            .collect::<Result<_, LinkError>>()?;
        let views = views
            .into_iter()
            .map(|mut view| {
                poll(cancel)?;
                view.sort_unstable();
                if let Some(pair) = view.windows(2).find(|pair| pair[0].0 == pair[1].0) {
                    return Err(LinkError::IncompatibleInterface { slot: pair[1].1 });
                }
                Ok(view.into_boxed_slice())
            })
            .collect::<Result<_, LinkError>>()?;
        Ok(Self {
            slots,
            pending: applications,
            views,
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
        Ok(InterfaceCall { view, slot })
    }

    fn trait_abi(&self, declaration: &DefinitionId) -> Option<&'a TraitDef> {
        self.traits
            .get(&(declaration.module(), declaration.name()?))
            .copied()
    }

    pub(super) fn native_view(&mut self, interface: &NominalTy) -> Result<ViewId, LinkError> {
        Ok(self.slots.view(interface)?.id)
    }

    pub(super) fn native_upcast(
        &self,
        source: &NominalTy,
        target: &NominalTy,
        cancel: &CancellationToken,
    ) -> Result<bool, LinkError> {
        let receiver = Ty::self_type(source.declaration.clone());
        match interface_upcast_targets(source, &receiver, cancel, &|id| {
            self.trait_abi(id).map(TraitDef::ancestry)
        }) {
            Ok(targets) => Ok(targets.contains(target)),
            Err(TypeTransformError::Cancelled) => Err(LinkError::Cancelled),
            Err(_) => Ok(false),
        }
    }

    /// Prepare a bundled no-argument interface call using the same slot and ABI
    /// checks as a bytecode call. Names and semantic types stay on the link side.
    pub(super) fn native_method(
        &mut self,
        interface: &NominalTy,
        name: &str,
        result: &Ty,
        cancel: &CancellationToken,
    ) -> Result<Option<(ViewId, InterfaceCall)>, LinkError> {
        let Some(abi) = self.trait_abi(&interface.declaration) else {
            return Ok(None);
        };
        let mut methods = abi
            .methods
            .iter()
            .enumerate()
            .filter(|(_, method)| method.signature.name == name);
        let Some((slot, _)) = methods.next() else {
            return Ok(None);
        };
        if methods.next().is_some() {
            return Ok(None);
        }
        let slot = slot as u32;
        let contract = InterfaceCallContract {
            constructions: vec![],
            normalizations: vec![],
            receiver: None,
            operations: vec![],
            interface: interface.clone(),
            method_slot: slot,
            arguments: vec![],
        };
        match contract.signature(abi, cancel) {
            Ok(signature)
                if signature.has_receiver
                    && signature.params == [Ty::interface(interface.clone())]
                    && signature.result == *result
                    && signature.bounds.is_empty() => {}
            Err(TypeTransformError::Cancelled) => return Err(LinkError::Cancelled),
            _ => return Ok(None),
        }
        let view = self.slots.method(interface, slot, &[], result)?;
        Ok(Some((view, InterfaceCall { view, slot })))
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
                    receiver,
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
                    && (old.view != view || old.targets != targets)
                {
                    return Err(LinkError::IncompatibleInterface { slot: slot as u32 });
                }
                Ok(Application {
                    view,
                    receiver,
                    targets,
                })
            })
            .collect::<Result<_, LinkError>>()?;
        Ok(InterfaceTables {
            applications,
            views: mem::take(&mut self.views),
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
