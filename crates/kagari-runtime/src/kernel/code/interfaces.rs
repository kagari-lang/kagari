use std::collections::HashMap;

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::compact::{
    program::{CompactTarget, CompactVTable, SlotType},
    verify::VerifiedCompactProgram,
};
use kagari_exec::{
    call_contracts::interface::InterfaceCallContract,
    declarations::TraitDef,
    decode_limits::MAX_TABLE_RECORDS,
    exec_types::{InterfaceTable, PublicItem},
    ids::FunctionRef,
};
use kagari_types::{
    callable::Signature,
    ty::{Ty, TyKind},
};

use super::{LinkError, poll};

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
    // Verification ties every target to its exact authored implementation.
    // The first stable target identifies the application even if impl
    // occurrences move, but reload must preserve every entry in slot order.
    slots: HashMap<FunctionRef, u32>,
    applications: Box<[Box<[InterfaceMethod]>]>,
}

pub(super) struct InterfaceModule<'a> {
    pub(super) vtables: Box<[u32]>,
    owner: &'a ModuleIdentity,
    traits: HashMap<&'a str, &'a TraitDef>,
}

impl InterfaceTables {
    pub(super) fn link<'a>(
        product: &'a VerifiedCompactProgram,
        previous: Option<&Self>,
        functions: &[FunctionRef],
        cancel: &CancellationToken,
    ) -> Result<(Self, HashMap<&'a ModuleIdentity, InterfaceModule<'a>>), LinkError> {
        let mut slots = HashMap::new();
        let mut applications = Vec::new();
        if let Some(base) = previous {
            applications.resize_with(base.applications.len(), || None);
        }
        let mut modules = HashMap::new();
        for module in &product.program().modules {
            poll(cancel)?;
            let mut vtables = Vec::with_capacity(module.vtables.len());
            let mut declarations = HashMap::new();
            let mut traits = HashMap::new();
            for item in &module.contract.public_items {
                poll(cancel)?;
                match item {
                    PublicItem::InterfaceTable(abi) if !module.vtables.is_empty() => {
                        declarations.insert(&abi.key, abi.as_ref());
                    }
                    PublicItem::Trait(abi) => {
                        traits.insert(abi.name.as_str(), abi);
                    }
                    _ => {}
                }
            }
            for record in &module.contract.trait_contracts {
                poll(cancel)?;
                traits.insert(record.abi.name.as_str(), &record.abi);
            }
            for table in &module.vtables {
                poll(cancel)?;
                let abi = declarations[&table.application.key];
                let methods = link_methods(product, table, abi, functions, cancel)?;
                let first = methods[0].target;
                let slot = if let Some((base, slot)) =
                    previous.and_then(|base| base.slots.get(&first).map(|&slot| (base, slot)))
                {
                    if base.applications[slot as usize] != methods {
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
                assert!(
                    slots.insert(first, slot).is_none(),
                    "verified method ownership is unique to each application"
                );
                vtables.push(slot);
            }
            modules.insert(
                &module.identity,
                InterfaceModule {
                    vtables: vtables.into_boxed_slice(),
                    owner: &module.identity,
                    traits,
                },
            );
        }
        let applications = applications
            .into_iter()
            .enumerate()
            .map(|(slot, methods)| {
                poll(cancel)?;
                methods.ok_or(LinkError::IncompatibleInterface { slot: slot as u32 })
            })
            .collect::<Result<_, _>>()?;
        Ok((
            Self {
                slots,
                applications,
            },
            modules,
        ))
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

fn link_methods(
    product: &VerifiedCompactProgram,
    table: &CompactVTable,
    abi: &InterfaceTable,
    functions: &[FunctionRef],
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
            let body = product.function(*wire).expect("verified interface method");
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
                target: functions[wire.index()],
            })
        })
        .collect()
}

impl InterfaceModule<'_> {
    pub(super) fn call(
        &self,
        product: &VerifiedCompactProgram,
        wire: FunctionRef,
        index: u32,
        refs: &[SlotType],
        receiver: u32,
        cancel: &CancellationToken,
    ) -> Result<InterfaceCall, LinkError> {
        let contract = product
            .interface_call(wire, index)
            .expect("verified interface call");
        // Verified compact calls name a closed, single-segment local trait.
        let declaration = &contract.interface.declaration;
        debug_assert_eq!(declaration.module(), self.owner);
        let abi = self.traits[declaration.name().expect("verified trait identity")];
        let signature = contract.signature(abi, cancel);
        poll(cancel)?;
        let mut signature = signature.expect("verified interface call signature");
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
