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
    updates::demands::NativeClosure,
};
use kagari_types::ty::{
    NominalTy, Ty, matching::matches_except_projections, substitution::TypeTransformError,
};
use std::{fmt, sync::Arc};

pub mod methods;

#[derive(Clone)]
pub(super) struct UpdateCoverage {
    pub methods: Arc<Vec<ConstructionMethod>>,
    pub constructions: Vec<InterfaceTableApplication>,
    pub layouts: Vec<Ty>,
    pub natives: Vec<NativeClosure<'static>>,
}

impl fmt::Debug for UpdateCoverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateCoverage")
            .field("method_count", &self.methods.len())
            .field("constructions", &self.constructions)
            .field("layouts", &self.layouts)
            .field("native_count", &self.natives.len())
            .finish()
    }
}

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
    natives: &[NativeClosure<'_>],
    cancel: &CancellationToken,
) -> Result<(Vec<ConstructionBody>, Vec<ConstructionMethod>), TypeTransformError> {
    let mut bodies = Vec::new();
    for module in modules {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        for function in &module.functions {
            bodies.push(function_construction(function, &module.functions, cancel)?);
        }
    }
    for native in natives {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if let Some(body) = native_construction(&native.import) {
            bodies.push(body);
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
) -> Result<UpdateCoverage, TypeTransformError> {
    let mut natives = Vec::new();
    for module in modules {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        for import in module.native_applications() {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            natives.push(NativeClosure::owned(
                module.identity.clone(),
                import.clone(),
            ));
        }
    }
    let (bodies, methods) = collect(modules, &natives, cancel)?;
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
    let mut constructions = Vec::new();
    let mut layouts = Vec::new();
    for module in modules {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        constructions.extend(
            module
                .interface_instances
                .iter()
                .filter(|instance| instance.arguments.iter().all(Ty::is_concrete))
                .cloned(),
        );
        for layout in &module.structures {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            if layout.arguments.iter().all(Ty::is_concrete) {
                layouts.push(Ty::structure(NominalTy {
                    declaration: layout.declaration.clone(),
                    arguments: layout.arguments.clone(),
                    associated_types: Default::default(),
                }));
            }
        }
        for layout in &module.enumerations {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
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
        natives,
    })
}
