//! Resolve construction dispatch against current borrowed output inventories.

use crate::function::{MirFunction, MirModule};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity},
};
use kagari_exec::{
    call_contracts::construction::ConstructionMethod,
    declarations::callable::CallableImplementation,
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTableApplication, ModuleContract, PublicItem,
        trait_contract,
    },
    native_import::NativeImport,
};
use kagari_types::ty::{GenericParam, Ty, TyKind, substitution::TypeTransformError};
use std::collections::HashSet;

/// A module view also usable before bridge wrappers receive candidate-local IDs.
pub struct ConstructionModule<'a> {
    pub identity: &'a ModuleIdentity,
    pub functions: &'a [MirFunction],
    pub bridge_functions: &'a [MirFunction],
    pub native_targets: &'a [NativeImport],
    pub interface_instances: &'a [InterfaceTableApplication],
    pub abi: &'a ModuleContract,
}

impl<'a> From<&'a MirModule> for ConstructionModule<'a> {
    fn from(module: &'a MirModule) -> Self {
        Self {
            identity: &module.identity,
            functions: &module.functions,
            bridge_functions: &[],
            native_targets: &module.native_targets,
            interface_instances: &module.interface_instances,
            abi: &module.abi,
        }
    }
}

impl<'a> ConstructionModule<'a> {
    fn functions(&self) -> impl Iterator<Item = &'a MirFunction> {
        self.functions.iter().chain(self.bridge_functions)
    }
}

/// Refresh slot selection when bodies, native targets or interface tables grow.
/// Missing products are not cached as resolved; independent verification checks
/// the final closed graph using the same selection rules.
pub fn construction_methods(
    modules: &[ConstructionModule<'_>],
    cancel: &CancellationToken,
) -> Result<Vec<ConstructionMethod>, TypeTransformError> {
    let mut methods = Vec::new();
    let mut seen = HashSet::new();
    for owner in modules {
        for instance in owner.interface_instances {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            if !instance.arguments.iter().all(Ty::is_concrete) || !seen.insert(instance.clone()) {
                continue;
            }
            let Some((module, table)) = modules.iter().find_map(|module| {
                module.abi.public_items.iter().find_map(|item| match item {
                    PublicItem::InterfaceTable(table) if table.key == instance.key => {
                        Some((module, table))
                    }
                    _ => None,
                })
            }) else {
                continue;
            };
            let Some(table) = table.instantiate(&instance.arguments, &[]) else {
                continue;
            };
            let TyKind::Trait(interface) = table.trait_type.kind() else {
                continue;
            };
            let Some(contract) = modules.iter().find_map(|module| {
                trait_contract(
                    module.identity,
                    &module.abi.public_items,
                    &module.abi.trait_contracts,
                    &interface.declaration,
                )
            }) else {
                continue;
            };
            for method in &table.methods {
                cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
                let Some(slot) = contract
                    .methods
                    .iter()
                    .position(|required| required.signature.name == method.signature.name)
                else {
                    continue;
                };
                let authored = instance.key.authored().and_then(|id| {
                    id.child(DefinitionKind::Method, &method.signature.name, 0)
                        .ok()
                });
                let wrapper = interface
                    .declaration
                    .child(DefinitionKind::Method, &method.signature.name, 0)
                    .ok()
                    .and_then(|member| instance.key.wrapper(&member));
                let selected = match &method.implementation {
                    CallableImplementation::Native(_) => {
                        let Some(declaration) = authored else {
                            return Err(TypeTransformError::InvalidContract);
                        };
                        let shared_receiver = !instance.arguments.is_empty()
                            && method.signature.bounds.iter().any(|bound| {
                                bound.constraints.iter().any(|constraint| {
                                    !table.bounds.iter().any(|assumed| {
                                        assumed.ty == bound.ty
                                            && assumed.constraints.contains(constraint)
                                    })
                                })
                            });
                        let arguments: Vec<_> = instance
                            .arguments
                            .iter()
                            .cloned()
                            .chain(method.signature.generic_params.iter().map(|p| p.as_type()))
                            .collect();
                        let identity = ConcreteFunctionIdentity {
                            generated: None,
                            declaration: declaration.clone(),
                            arguments: if shared_receiver {
                                (0..arguments.len())
                                    .map(|position| {
                                        GenericParam {
                                            owner: (&declaration).into(),
                                            position,
                                        }
                                        .as_type()
                                    })
                                    .collect()
                            } else {
                                arguments.clone()
                            },
                        };
                        module
                            .native_targets
                            .iter()
                            .find(|target| target.instance == identity)
                            .map(|target| {
                                let entry = if shared_receiver {
                                    arguments
                                } else {
                                    method
                                        .signature
                                        .generic_params
                                        .iter()
                                        .map(|p| p.as_type())
                                        .collect()
                                };
                                (target.instance.clone(), entry)
                            })
                    }
                    _ => {
                        let target = if let Some(wrapper) = wrapper {
                            module
                                .functions()
                                .find(|function| function.instance == wrapper)
                        } else if let Some(declaration) = authored {
                            module
                                .functions()
                                .find(|function| {
                                    function.instance.generated.is_none()
                                        && function.instance.declaration == declaration
                                        && function.instance.arguments == instance.arguments
                                })
                                .or_else(|| {
                                    module.functions().find(|function| {
                                        function.instance.generated.is_none()
                                            && function.instance.declaration == declaration
                                            && function.instance.arguments.is_empty()
                                    })
                                })
                        } else {
                            None
                        };
                        target.and_then(|target| {
                            let parameter_count = target
                                .semantic
                                .generic
                                .as_ref()
                                .map_or(0, |body| body.parameters.len());
                            let mut arguments = if parameter_count
                                == method.signature.generic_params.len()
                            {
                                Vec::new()
                            } else if parameter_count
                                == instance.arguments.len() + method.signature.generic_params.len()
                            {
                                instance.arguments.clone()
                            } else {
                                return None;
                            };
                            arguments.extend(
                                method.signature.generic_params.iter().map(|p| p.as_type()),
                            );
                            Some((target.instance.clone(), arguments))
                        })
                    }
                };
                let Some((body, arguments)) = selected else {
                    continue;
                };
                methods.push(ConstructionMethod {
                    interface: interface.clone(),
                    receiver: table.for_type.clone(),
                    slot: slot as u32,
                    body,
                    parameters: method.signature.generic_params.clone(),
                    arguments,
                });
            }
        }
    }
    Ok(methods)
}
