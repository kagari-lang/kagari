//! Extract concrete construction demands from MIR's checked callable structure.
use crate::{
    function::{MirFunction, MirModule},
    instruction::{ConstructionTarget as MirConstruction, Instruction},
    program::construction::methods::{ConstructionModule, construction_methods},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    call_contracts::construction::{
        ConstructionBody, ConstructionMethod, ConstructionStep, closed_constructions,
        native_construction,
    },
    exec_types::{InterfaceTable, InterfaceTableApplication, PublicItem},
};
use kagari_types::ty::{
    Ty, matching::matches_except_projections, substitution::TypeTransformError,
};

pub mod methods;

/// Match the actual receiver and destination of a declared boxing instruction.
/// The caller has already resolved the table key within the module's dependencies.
pub(super) fn matches_operands(
    table: &InterfaceTable,
    arguments: &[Ty],
    receiver: &Ty,
    view: &Ty,
    cancel: &CancellationToken,
) -> bool {
    let Some(table) = table.instantiate(arguments, &[]) else {
        return false;
    };
    receiver.is_concrete()
        && view.is_concrete()
        && matches_except_projections(&table.trait_type, view, cancel).unwrap_or(false)
        && matches_except_projections(&table.for_type, receiver, cancel).unwrap_or(false)
}

/// Extract the construction-relevant graph of one completed body.
/// Closure/Future targets index `functions`, which must contain the drained local
/// planner bodies. Callers retain this summary instead of rescanning instructions.
pub fn function_construction(
    function: &MirFunction,
    functions: &[MirFunction],
    cancel: &CancellationToken,
) -> Result<ConstructionBody, TypeTransformError> {
    let mut steps = Vec::new();
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        match instruction {
            Instruction::MakeInterface {
                target:
                    MirConstruction::Declared {
                        implementation,
                        arguments,
                        operations,
                        constructions,
                        ..
                    },
                ..
            } => {
                steps.push(ConstructionStep::Evidence {
                    operations: operations.clone(),
                    constructions: constructions.clone(),
                });
                steps.push(ConstructionStep::Interface(InterfaceTableApplication {
                    key: implementation.clone(),
                    arguments: arguments.clone(),
                }));
            }
            Instruction::MakeSourceFunction { target, .. } => {
                steps.push(ConstructionStep::Call {
                    body: (**target).clone(),
                    arguments: vec![],
                });
            }
            Instruction::MakeClosure {
                function: target, ..
            }
            | Instruction::MakeFuture {
                function: target, ..
            } => {
                let target = functions
                    .get(target.index())
                    .ok_or(TypeTransformError::InvalidContract)?;
                steps.push(ConstructionStep::Call {
                    body: target.instance.clone(),
                    arguments: vec![],
                });
            }
            _ => {}
        }
    }
    Ok(ConstructionBody {
        identity: function.instance.clone(),
        parameters: vec![],
        steps,
    })
}

fn collect(
    modules: &[&MirModule],
    cancel: &CancellationToken,
) -> Result<(Vec<ConstructionBody>, Vec<ConstructionMethod>), TypeTransformError> {
    let mut bodies = Vec::new();
    for module in modules {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        for function in &module.functions {
            bodies.push(function_construction(function, &module.functions, cancel)?);
        }
    }
    for module in modules {
        for import in module.native_applications() {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            if let Some(body) = native_construction(import) {
                bodies.push(body);
            }
        }
    }
    let views = modules
        .iter()
        .map(|module| ConstructionModule::from(*module))
        .collect::<Vec<_>>();
    Ok((bodies, construction_methods(&views, cancel)?))
}

pub(super) fn verify_closed_interfaces(
    modules: &[&MirModule],
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError> {
    let (bodies, methods) = collect(modules, cancel)?;
    for demand in closed_constructions(&bodies, &methods, cancel)? {
        let Some((owner, _)) = modules.iter().find_map(|module| {
            module.abi.public_items.iter().find_map(|item| match item {
                PublicItem::InterfaceTable(table) if table.key == demand.key => table
                    .instantiate(&demand.arguments, &[])
                    .map(|table| (module, table)),
                _ => None,
            })
        }) else {
            return Err(TypeTransformError::InvalidContract);
        };
        if !owner.interface_instances.contains(&demand) {
            return Err(TypeTransformError::InvalidContract);
        }
    }
    Ok(())
}
