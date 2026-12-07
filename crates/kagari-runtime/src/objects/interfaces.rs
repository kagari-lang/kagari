//! Share applied interface descriptions while keeping receiver views independent.
pub(crate) mod cache;
pub(crate) mod description;
use crate::{
    Runtime,
    error::RuntimeError,
    execution::roots::SessionId,
    execution_metadata::{environments::AdmittedEnvironment, managed::sources::MetadataSource},
    frame::types::{
        EnvironmentRecord, TypeEnvironment, arguments::TypeArgument,
        construction::ConstructionScope,
    },
    module::ExecutableModule,
    objects::{
        calls,
        interfaces::{
            cache::DescriptionKey,
            description::{
                InterfaceDescription, InterfaceMethodBinding, InterfaceParentBinding,
                InterfaceTableBinding,
            },
        },
    },
};
use kagari_base::identity::DefinitionKind;
use kagari_exec::exec_types::{self as abi, PublicItem};
use kagari_types::ty::{Ty, TyKind, substitution::TypeSubstitution};
use std::sync::Arc;

/// Checked table application facts. The enclosing source supplies all actual
/// program/environment backing; this borrowed request retains no graph on its own.
pub(crate) struct InterfaceRequest<'table> {
    pub(crate) implementation: &'table ExecutableModule,
    pub(crate) table: usize,
    pub(crate) arguments: &'table [TypeArgument],
    pub(crate) environment: Option<&'table TypeEnvironment>,
}

pub(crate) struct PreparedInterface {
    pub(crate) description: Arc<InterfaceDescription>,
    pub(crate) environment: Option<AdmittedEnvironment>,
}

impl Runtime {
    pub(crate) fn prepare_interface_description(
        &mut self,
        execution: SessionId,
        request: InterfaceRequest<'_>,
        protected: &[MetadataSource<'_>],
    ) -> Result<PreparedInterface, RuntimeError> {
        let InterfaceRequest {
            implementation,
            table: table_index,
            arguments,
            environment: construction_environment,
        } = request;
        self.resources.poll_execution()?;
        let invalid = || RuntimeError::module_validation("invalid interface implementation table");
        self.validate_executable_module(implementation)?;
        for (index, argument) in arguments.iter().enumerate() {
            if index.is_multiple_of(1024) {
                self.resources.poll_execution()?;
            }
            argument.validate(self)?;
        }
        let concrete_arguments = arguments
            .iter()
            .map(|argument| argument.ty().clone())
            .collect::<Vec<_>>();
        let linked = implementation
            .bytecode
            .interface_tables
            .get(table_index)
            .ok_or_else(invalid)?;
        if linked.arguments.iter().all(Ty::is_concrete) && linked.arguments != concrete_arguments {
            return Err(invalid());
        }
        let template = implementation
            .bytecode
            .public_items
            .iter()
            .find_map(|item| match item {
                PublicItem::InterfaceTable(table) if table.key == linked.key => {
                    Some(table.as_ref())
                }
                _ => None,
            })
            .ok_or_else(invalid)?;
        let parent = if template.generic_params.is_empty() {
            None
        } else {
            construction_environment
                .map(|environment| self.environment_snapshot_in(protected, environment))
                .transpose()?
        };
        let constructions = (!template.generic_params.is_empty()).then(|| {
            let mut scope = ConstructionScope::new(implementation);
            if let Some(parent) = &parent {
                scope.extend(&parent.record.constructions);
            }
            scope
        });
        let operations = parent
            .as_ref()
            .map(|parent| parent.record.operations().clone())
            .unwrap_or_default();
        let key = DescriptionKey {
            owner: implementation.key(),
            table: table_index,
            arguments: arguments
                .iter()
                .map(|argument| argument.identity(implementation).ok_or_else(invalid))
                .collect::<Result<_, _>>()?,
            operations: operations.identity(),
            constructions: constructions
                .as_ref()
                .map(|scope| scope.identity())
                .unwrap_or_default(),
        };
        if let Some(description) = self.interface_descriptions.get(&key) {
            match &description.environment {
                None => {
                    return Ok(PreparedInterface {
                        description,
                        environment: None,
                    });
                }
                Some(facts) => {
                    if let Some(environment) =
                        self.copy_environment_in(execution, facts, protected)?
                    {
                        return Ok(PreparedInterface {
                            description,
                            environment: Some(environment),
                        });
                    }
                    // The weak cache retained facts, not this environment's
                    // managed backing. Rebuild from the real incoming sources.
                }
            }
        }
        let table = template
            .instantiate(&concrete_arguments, &[])
            .ok_or_else(invalid)?;
        let admitted_environment = if template.generic_params.is_empty() {
            None
        } else {
            let mut environment = EnvironmentRecord::new(
                implementation,
                template.generic_params.clone(),
                arguments.to_vec(),
            )?;
            environment.set_constructions(constructions.expect("generic construction scope"));
            environment.extend_operations(operations);
            Some(self.alloc_environment(execution, environment, protected)?)
        };
        let environment = admitted_environment
            .as_ref()
            .map(|environment| environment.facts().clone());
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in template.generic_params.iter().zip(&concrete_arguments) {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        let concrete_type = table.for_type.clone();
        if !concrete_type.is_concrete() {
            return Err(invalid());
        }
        let TyKind::Trait(interface) = table.trait_type.kind() else {
            return Err(invalid());
        };
        if !table.trait_type.is_concrete() {
            return Err(invalid());
        }
        let interface_declaration = &interface.declaration;
        let module = interface_declaration.module();
        let trait_contract = implementation
            .members()
            .find(|member| &member.bytecode.identity == module)
            .and_then(|member| {
                abi::trait_contract(
                    &member.bytecode.identity,
                    &member.bytecode.public_items,
                    &member.bytecode.trait_contracts,
                    interface_declaration,
                )
                .cloned()
            })
            .ok_or_else(invalid)?;
        if table.methods.iter().any(|method| {
            !trait_contract
                .methods
                .iter()
                .any(|declared| declared.signature.name == method.signature.name)
        }) {
            return Err(invalid());
        }
        let mut methods = Vec::new();
        methods
            .try_reserve_exact(trait_contract.methods.len())
            .map_err(|_| RuntimeError::resource_limit("interface method facts"))?;
        for (index, declared) in trait_contract.methods.iter().enumerate() {
            if index.is_multiple_of(1024) {
                self.resources.poll_execution()?;
            }
            let method = template
                .methods
                .iter()
                .find(|method| method.signature.name == declared.signature.name);
            let Some(method) = method else {
                return Err(invalid());
            };
            let method_id = interface_declaration
                .child(DefinitionKind::Method, &method.signature.name, 0)
                .map_err(|_| invalid())?;
            let mut candidates = linked
                .methods
                .iter()
                .filter(|slot| slot.method == method_id);
            if !method.signature.generic_params.is_empty() {
                return Err(invalid());
            }
            let Some(slot) = candidates.next() else {
                return Err(invalid());
            };
            if candidates.next().is_some() {
                return Err(invalid());
            }

            methods.push(Some(InterfaceMethodBinding {
                identity: Default::default(),

                method: method_id,
                target: slot.target,
                parameter_types: method
                    .signature
                    .params
                    .iter()
                    .map(|param| param.ty.clone())
                    .collect(),
                return_type: method.signature.return_type.clone(),
            }));
        }
        let receiver_table = InterfaceTableBinding {
            owner: implementation.clone(),
            table: table_index,
            arguments: concrete_arguments.clone(),
            environment: environment.clone(),
        };

        let description = Arc::new(InterfaceDescription {
            receiver_table,
            parents: linked
                .parents
                .iter()
                .enumerate()
                .map(|(index, parent)| {
                    if index.is_multiple_of(1024) {
                        self.resources.poll_execution()?;
                    }
                    Ok(InterfaceParentBinding {
                        interface: substitution
                            .apply_nominal(&parent.interface, &Default::default())
                            .map_err(|_| invalid())?,
                        binding: calls::interface_binding(
                            implementation,
                            &parent.implementation,
                            environment.clone(),
                        )?,
                    })
                })
                .collect::<Result<_, RuntimeError>>()?,
            concrete_type,
            concrete_expression: template.for_type.clone(),
            interface_type: table.trait_type,
            interface_expression: template.trait_type.clone(),
            environment,
            implementation: implementation.clone(),
            methods,
        });
        self.interface_descriptions
            .insert(key, &description)
            .map_err(|_| RuntimeError::resource_limit("interface description cache"))?;
        Ok(PreparedInterface {
            description,
            environment: admitted_environment,
        })
    }
}

#[cfg(test)]
mod tests;
