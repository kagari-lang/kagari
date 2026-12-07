use std::collections::{HashMap, HashSet};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_bytecode::compact::program::{
    CompactFunction, CompactModule, CompactTarget, CompactVTable, SlotType,
};
use kagari_exec::{
    call_contracts::interface::InterfaceCallContract,
    declarations::TraitDef,
    decode_limits::MAX_TABLE_RECORDS,
    exec_types::{
        InterfaceTable, PublicItem,
        named::correspondence::normalization::{DefinitionNormalization, NormalizeDefinitions},
    },
    ids::FunctionRef,
};
use kagari_types::{
    callable::Signature,
    ty::{Ty, TyKind, substitution::TypeTransformError},
};

use super::{LinkError, SlotPlan, StagedProgram, poll, reload::ReloadPlan};

#[derive(Debug, PartialEq, Eq)]
pub(in crate::kernel) struct InterfaceCall {
    contract: InterfaceCallContract,
    signature: Signature,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::kernel) struct InterfaceMethod {
    call: InterfaceCall,
    receiver: Ty,
    pub(in crate::kernel) target: FunctionRef,
}

impl InterfaceMethod {
    pub(in crate::kernel) fn matches(&self, call: &InterfaceCall, body: &Signature) -> bool {
        self.call == *call
            && body.params.split_first().is_some_and(|(receiver, args)| {
                *receiver == self.receiver && args == call.signature.params
            })
            && body.result == call.signature.result
    }
}

/// Slots are lineage-local and append-only. A later image must still cover
/// every admitted witness: a retained frame can box it even if no current code does.
#[derive(Debug, Default)]
pub(in crate::kernel) struct InterfaceTables {
    applications: Box<[Box<[InterfaceMethod]>]>,
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct InterfaceKey {
    trait_type: Ty,
    receiver: Ty,
}

impl NormalizeDefinitions for InterfaceKey {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            trait_type: self.trait_type.normalize_definitions(mapper)?,
            receiver: self.receiver.normalize_definitions(mapper)?,
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct InterfaceSlots(HashMap<InterfaceKey, u32>);

impl DefinitionReferences for InterfaceSlots {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        for key in self.0.keys() {
            key.trait_type.visit_definition_ids(visit, cancel)?;
            key.receiver.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

pub(super) struct InterfaceModule<'a> {
    pub(super) vtables: Box<[u32]>,
    owner: &'a ModuleIdentity,
    traits: HashMap<&'a str, &'a TraitDef>,
}

impl InterfaceTables {
    pub(super) fn link<'a>(
        module_facts: &'a [CompactModule],
        bodies: &[CompactFunction],
        vtable_abis: &[Vec<usize>],
        previous: Option<&StagedProgram>,
        plan: Option<&ReloadPlan>,
        functions: &SlotPlan,
        cancel: &CancellationToken,
    ) -> Result<(InterfaceSlots, Self, Vec<InterfaceModule<'a>>), LinkError> {
        let mut slots = HashMap::new();
        let mut applications = Vec::new();
        let mut inherited = HashMap::new();
        let mut seen = HashSet::new();
        if let Some((base, plan)) = previous.zip(plan) {
            applications.resize_with(base.image.interfaces.applications.len(), || None);
            for (key, &slot) in &base.reload.interface_slots.0 {
                poll(cancel)?;
                let key = plan.previous.normalize(key, cancel)?;
                if inherited.insert(key, slot).is_some() {
                    return Err(LinkError::IncompatibleInterface { slot });
                }
            }
        }
        let mut modules = Vec::with_capacity(module_facts.len());
        for (module, abi_indices) in module_facts.iter().zip(vtable_abis) {
            poll(cancel)?;
            let mut vtables = Vec::with_capacity(module.vtables.len());
            let mut traits = HashMap::new();
            for item in &module.contract.public_items {
                poll(cancel)?;
                if let PublicItem::Trait(abi) = item {
                    traits.insert(abi.name.as_str(), abi);
                }
            }
            for record in &module.contract.trait_contracts {
                poll(cancel)?;
                traits.insert(record.abi.name.as_str(), &record.abi);
            }
            for (table, &abi_index) in module.vtables.iter().zip(abi_indices) {
                poll(cancel)?;
                let PublicItem::InterfaceTable(abi) = &module.contract.public_items[abi_index]
                else {
                    unreachable!("verified interface table ABI");
                };
                let methods = link_methods(bodies, table, abi, functions, cancel)?;
                let key = InterfaceKey {
                    trait_type: abi.trait_type.clone(),
                    receiver: abi.for_type.clone(),
                };
                let old_slot = if let Some(plan) = plan {
                    let normalized = plan.candidate.normalize(&key, cancel)?;
                    let slot = inherited.get(&normalized).copied();
                    if !seen.insert(normalized) {
                        return Err(LinkError::IncompatibleInterface {
                            slot: slot.unwrap_or(applications.len() as u32),
                        });
                    }
                    slot
                } else {
                    None
                };
                let slot = if let Some(slot) = old_slot {
                    let (base, plan) = previous.zip(plan).expect("inherited interface slot");
                    let old = &base.image.interfaces.applications[slot as usize];
                    if applications[slot as usize].is_some()
                        || !methods_preserved(old, &methods, plan, cancel)?
                    {
                        return Err(LinkError::IncompatibleInterface { slot });
                    }
                    applications[slot as usize] = Some(methods);
                    slot
                } else {
                    if applications.len() == MAX_TABLE_RECORDS {
                        return Err(LinkError::InterfaceSlotLimit);
                    }
                    let slot = applications.len() as u32;
                    applications.push(Some(methods));
                    slot
                };
                if slots.insert(key, slot).is_some() {
                    return Err(LinkError::IncompatibleInterface { slot });
                }
                vtables.push(slot);
            }
            modules.push(InterfaceModule {
                vtables: vtables.into_boxed_slice(),
                owner: &module.identity,
                traits,
            });
        }
        let applications = applications
            .into_iter()
            .enumerate()
            .map(|(slot, methods)| {
                poll(cancel)?;
                methods.ok_or(LinkError::IncompatibleInterface { slot: slot as u32 })
            })
            .collect::<Result<_, _>>()?;
        Ok((InterfaceSlots(slots), Self { applications }, modules))
    }

    pub(in crate::kernel) fn method(
        &self,
        application: u32,
        call: &InterfaceCall,
    ) -> Option<&InterfaceMethod> {
        self.applications
            .get(application as usize)?
            .get(call.contract.method_slot as usize)
    }
}

fn methods_preserved(
    old: &[InterfaceMethod],
    new: &[InterfaceMethod],
    plan: &ReloadPlan,
    cancel: &CancellationToken,
) -> Result<bool, LinkError> {
    if old.len() != new.len() {
        return Ok(false);
    }
    // The normalized table key determines the receiver and trait. Target and
    // signature must still be preserved at each method ordinal.
    for (old, new) in old.iter().zip(new) {
        poll(cancel)?;
        if old.target != new.target
            || !plan.equivalent(&old.call.signature, &new.call.signature, cancel)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn link_methods(
    bodies: &[CompactFunction],
    table: &CompactVTable,
    abi: &InterfaceTable,
    functions: &SlotPlan,
    cancel: &CancellationToken,
) -> Result<Box<[InterfaceMethod]>, LinkError> {
    let TyKind::Trait(interface) = abi.trait_type.kind() else {
        unreachable!("verified interface declaration");
    };
    table
        .targets
        .iter()
        .enumerate()
        .map(|(slot, target)| {
            poll(cancel)?;
            let CompactTarget::Function(wire) = target else {
                unreachable!("verified synchronous script interface target");
            };
            let body = &bodies[wire.index()];
            Ok(InterfaceMethod {
                call: InterfaceCall {
                    contract: InterfaceCallContract {
                        interface: interface.clone(),
                        method_slot: slot as u32,
                        receiver: None,
                        arguments: Vec::new(),
                        constructions: Vec::new(),
                        normalizations: Vec::new(),
                        operations: Vec::new(),
                    },
                    signature: Signature {
                        params: body.signature.params[1..].to_vec(),
                        result: body.signature.result.clone(),
                    },
                },
                receiver: abi.for_type.clone(),
                target: functions.wire_to_stable[wire.index()]
                    .expect("verified named method target"),
            })
        })
        .collect()
}

impl InterfaceModule<'_> {
    pub(super) fn call(
        &self,
        contract: &InterfaceCallContract,
        refs: &[SlotType],
        receiver: u32,
        cancel: &CancellationToken,
    ) -> Result<InterfaceCall, LinkError> {
        // Verified compact calls name a closed, single-segment local trait.
        let declaration = &contract.interface.declaration;
        debug_assert_eq!(declaration.module(), self.owner);
        let abi = self.traits[declaration.name().expect("verified trait identity")];
        let mut signature = match contract.signature(abi, cancel) {
            Err(TypeTransformError::Cancelled) => return Err(LinkError::Cancelled),
            signature => signature.expect("verified interface call signature"),
        };
        debug_assert_eq!(
            &signature.params[0],
            refs[receiver as usize].semantic_type()
        );
        signature.params.remove(0);
        Ok(InterfaceCall {
            contract: contract.clone(),
            signature: Signature {
                params: signature.params,
                result: signature.result,
            },
        })
    }
}
