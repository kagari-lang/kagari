//! Recheck concrete construction coverage using executable slots alone.
use crate::{
    artifact::MAX_ARTIFACT_TABLE_RECORDS,
    instruction::{BytecodeInstruction, CallTarget, ConstructionTarget as BytecodeConstruction},
    module::CallableTarget,
    program::BytecodeProgram,
    verifier::BytecodeVerificationError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    call_contracts::construction::{
        ConstructionBody, ConstructionMethod, ConstructionStep, closed_constructions,
        native_construction,
    },
    exec_types::{InterfaceTableApplication, PublicItem, trait_contract},
};
use kagari_types::ty::{NominalTy, Ty, TyKind};

use std::{fmt, sync::Arc};

#[derive(Clone)]
pub(crate) struct UpdateCoverage {
    pub methods: Arc<Vec<ConstructionMethod>>,
    pub constructions: Vec<InterfaceTableApplication>,
    pub layouts: Vec<Ty>,
}

impl fmt::Debug for UpdateCoverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateCoverage")
            .field("method_count", &self.methods.len())
            .field("constructions", &self.constructions)
            .field("layouts", &self.layouts)
            .finish()
    }
}

pub(super) fn verify(
    program: &BytecodeProgram,
    cancel: &CancellationToken,
) -> Result<UpdateCoverage, BytecodeVerificationError> {
    let invalid = || BytecodeVerificationError::InvalidInterfaceTable;
    let mut bodies = Vec::new();
    let mut methods = Vec::new();
    for module in &program.modules {
        cancel
            .check()
            .map_err(|_| BytecodeVerificationError::Cancelled)?;
        for function in &module.functions {
            let Some(identity) = &function.identity else {
                continue;
            };
            let mut steps = Vec::new();
            for instruction in &function.instructions {
                cancel
                    .check()
                    .map_err(|_| BytecodeVerificationError::Cancelled)?;
                match instruction {
                    BytecodeInstruction::MakeInterface {
                        target:
                            BytecodeConstruction::Declared {
                                module: owner,
                                implementation,
                                arguments,
                                operations,
                                constructions,
                                ..
                            },
                        ..
                    } => {
                        let table = &program.modules[owner.index()].interface_tables
                            [implementation.index()];
                        steps.push(ConstructionStep::Evidence {
                            operations: operations.clone(),
                            constructions: constructions.clone(),
                        });
                        steps.push(ConstructionStep::Interface(InterfaceTableApplication {
                            key: table.key.clone(),
                            arguments: arguments.clone(),
                        }));
                    }
                    BytecodeInstruction::Call {
                        callee: CallTarget::InterfaceMethod { contract, .. },
                        ..
                    } => {
                        steps.push(ConstructionStep::Evidence {
                            operations: contract.operations.clone(),
                            constructions: contract.constructions.clone(),
                        });
                        steps.push(ConstructionStep::Dispatch(contract.as_ref().clone()));
                    }
                    BytecodeInstruction::MakeClosure {
                        function: target, ..
                    }
                    | BytecodeInstruction::MakeFuture {
                        function: target, ..
                    } => {
                        let target = &module.functions[target.index()];
                        if let Some(identity) = &target.identity {
                            steps.push(ConstructionStep::Call {
                                body: identity.clone(),
                                arguments: vec![],
                            });
                        }
                    }
                    _ => {}
                }
            }
            bodies.push(ConstructionBody {
                identity: identity.clone(),
                parameters: vec![],
                steps,
            });
        }
        for import in &module.native_imports {
            if !bodies.iter().any(|body| body.identity == import.instance)
                && let Some(body) = native_construction(import)
            {
                bodies.push(body);
            }
        }
        for linked in &module.interface_tables {
            if !linked.arguments.iter().all(Ty::is_concrete) {
                continue;
            }
            let Some(template) = module.public_items.iter().find_map(|item| match item {
                PublicItem::InterfaceTable(table) if table.key == linked.key => Some(table),
                _ => None,
            }) else {
                continue;
            };
            let Some(table) = template.instantiate(&linked.arguments, &[]) else {
                continue;
            };
            let TyKind::Trait(interface) = table.trait_type.kind() else {
                continue;
            };
            let Some(contract) = program.modules.iter().find_map(|module| {
                trait_contract(
                    &module.identity,
                    &module.public_items,
                    &module.trait_contracts,
                    &interface.declaration,
                )
            }) else {
                continue;
            };
            for slot in &linked.methods {
                let identity = match slot.target {
                    CallableTarget::Script(target) => {
                        module.functions[target.index()].identity.as_ref()
                    }
                    CallableTarget::Native(target) => {
                        Some(&module.native_imports[target.index()].instance)
                    }
                };
                let Some(identity) = identity else {
                    continue;
                };
                let Some(name) = slot.method.name() else {
                    continue;
                };
                let Some(method_slot) = contract
                    .methods
                    .iter()
                    .position(|method| method.signature.name == name)
                else {
                    continue;
                };
                methods.push(ConstructionMethod {
                    interface: interface.clone(),
                    receiver: table.for_type.clone(),
                    slot: method_slot as u32,
                    body: identity.clone(),
                    parameters: vec![],
                    arguments: vec![],
                });
            }
        }
    }
    let demands = closed_constructions(&bodies, &methods, MAX_ARTIFACT_TABLE_RECORDS, cancel)
        .map_err(|_| invalid())?;
    for demand in demands {
        let Some((owner, _)) = program.modules.iter().find_map(|module| {
            module.public_items.iter().find_map(|item| match item {
                PublicItem::InterfaceTable(table) if table.key == demand.key => table
                    .instantiate(&demand.arguments, &[])
                    .map(|table| (module, table)),
                _ => None,
            })
        }) else {
            return Err(invalid());
        };
        if !owner
            .interface_tables
            .iter()
            .any(|table| table.key == demand.key && table.arguments == demand.arguments)
        {
            return Err(invalid());
        }
    }
    let mut constructions = Vec::new();
    let mut layouts = Vec::new();
    for module in &program.modules {
        for table in &module.interface_tables {
            cancel
                .check()
                .map_err(|_| BytecodeVerificationError::Cancelled)?;
            if table.arguments.iter().all(Ty::is_concrete) {
                constructions.push(InterfaceTableApplication {
                    key: table.key.clone(),
                    arguments: table.arguments.clone(),
                });
            }
        }
        for layout in &module.structures {
            cancel
                .check()
                .map_err(|_| BytecodeVerificationError::Cancelled)?;
            if layout.arguments.iter().all(Ty::is_concrete) {
                layouts.push(Ty::structure(NominalTy {
                    declaration: layout.declaration.clone(),
                    arguments: layout.arguments.clone(),
                    associated_types: Default::default(),
                }));
            }
        }
        for layout in &module.enumerations {
            cancel
                .check()
                .map_err(|_| BytecodeVerificationError::Cancelled)?;
            if layout.arguments.iter().all(Ty::is_concrete) {
                layouts.push(Ty::enumeration(NominalTy {
                    declaration: layout.declaration.clone(),
                    arguments: layout.arguments.clone(),
                    associated_types: Default::default(),
                }));
            }
        }
    }
    Ok(UpdateCoverage {
        methods: Arc::new(methods),
        constructions,
        layouts,
    })
}
