//! Concrete callable selections retain their supplying generations.
#[cfg(feature = "execution-diagnostics")]
use crate::diagnostics::{self, Event};
use kagari_types::ty::{Ty, TyKind};

use crate::{
    Runtime,
    error::RuntimeError,
    execution::roots::SessionId,
    execution_metadata::{
        groups::OperationId, managed::sources::MetadataSource, operation::BoundOperation,
    },
    frame::types::{TypeEnvironment, compatibility::TypeView, operations::OperationBindings},
    module::ExecutableModule,
    objects::interfaces::description::InterfaceResultBinding,
};
use std::sync::Arc;

use kagari_bytecode::{instruction::NativeImportId, module::CallableTarget};
use kagari_exec::{
    declarations::callable::CallableImplementation,
    exec_types as abi,
    exec_types::{InterfaceTableApplication, PublicItem},
    native_import::callables::NativeCallableApplication,
};

pub(super) fn interface_binding(
    implementation: &ExecutableModule,
    application: &InterfaceTableApplication,
    environment: Option<TypeEnvironment>,
) -> Result<InterfaceResultBinding, RuntimeError> {
    let invalid = || RuntimeError::module_validation("invalid selected interface binding");
    let module = application.key.module();
    let owner = implementation
        .members()
        .find(|owner| &owner.bytecode.identity == module)
        .ok_or_else(invalid)?;
    if !application.arguments.iter().all(Ty::is_concrete) {
        return Err(invalid());
    }
    let table = owner
        .bytecode
        .interface_tables
        .iter()
        .position(|table| table.key == application.key && table.arguments == application.arguments)
        .ok_or_else(invalid)?;
    Ok(InterfaceResultBinding {
        owner,
        table,
        arguments: application.arguments.clone(),
        environment,
    })
}

impl Runtime {
    /// Bind already-verified witnesses in their lexical executable scope. Host
    /// bindings use this same path without manufacturing an execution frame.
    pub(crate) fn bind_operations_in(
        &mut self,
        execution: SessionId,
        owner: &ExecutableModule,
        environment: Option<TypeEnvironment>,
        witnesses: &[NativeCallableApplication],
        protected: &mut Vec<MetadataSource<'_>>,
    ) -> Result<OperationBindings, RuntimeError> {
        if witnesses.is_empty() {
            return Ok(OperationBindings::default());
        }
        self.validate_executable_module(owner)?;
        let environment_id = environment.as_ref().map(|environment| environment.id);
        if let Some(prepared) = self
            .modules
            .operation_bindings(owner, environment_id, witnesses)
            && self.operations_are_protected(protected, &prepared)?
        {
            return Ok(prepared);
        }
        #[cfg(feature = "execution-diagnostics")]
        diagnostics::record(Event::OperationPreparation);
        let invalid = || RuntimeError::module_validation("invalid selected operation");
        let mut operations = OperationBindings::default();
        for (index, selected) in witnesses.iter().enumerate() {
            if index.is_multiple_of(1024) {
                self.resources.poll_execution()?;
            }
            let module = selected.instance.module();
            let owner = owner
                .members()
                .find(|owner| &owner.bytecode.identity == module)
                .ok_or_else(invalid)?;
            let target = match &selected.implementation {
                CallableImplementation::Script => owner
                    .bytecode
                    .functions
                    .iter()
                    .find(|function| function.identity.as_ref() == Some(&selected.instance))
                    .map(|function| CallableTarget::Script(function.id)),
                CallableImplementation::Native(binding) => owner
                    .bytecode
                    .native_imports
                    .iter()
                    .position(|import| {
                        import.instance == selected.instance
                            && import.binding == *binding
                            && import.signature == selected.signature
                    })
                    .map(|index| CallableTarget::Native(NativeImportId::new(index))),
                _ => None,
            }
            .ok_or_else(invalid)?;
            let module = selected.requirement.interface.declaration.module();
            let slot = owner
                .members()
                .find(|member| &member.bytecode.identity == module)
                .and_then(|member| {
                    abi::trait_contract(
                        &member.bytecode.identity,
                        &member.bytecode.public_items,
                        &member.bytecode.trait_contracts,
                        &selected.requirement.interface.declaration,
                    )
                    .and_then(|contract| {
                        contract.methods.iter().position(|method| {
                            selected.requirement.member.name()
                                == Some(method.signature.name.as_str())
                        })
                    })
                })
                .ok_or_else(invalid)? as u32;
            // The callable is already selected and proved. Read outputs
            // from its pinned implementation table; never search for a
            // different implementation while resolving a projection.
            let mut associated_interface = selected.requirement.interface.clone();
            for table in &owner.bytecode.interface_tables {
                if !table.methods.iter().any(|method| {
                    method.method == selected.requirement.member && method.target == target
                }) {
                    continue;
                }
                let Some(template) =
                    owner
                        .bytecode
                        .public_items
                        .iter()
                        .find_map(|item| match item {
                            PublicItem::InterfaceTable(template) if template.key == table.key => {
                                Some(template)
                            }
                            _ => None,
                        })
                else {
                    continue;
                };
                let Some(applied) = template.instantiate(&table.arguments, &[]) else {
                    continue;
                };
                let TyKind::Trait(interface) = applied.trait_type.into_kind() else {
                    continue;
                };
                if applied.for_type == selected.requirement.receiver
                    && interface.declaration == associated_interface.declaration
                    && interface.arguments == associated_interface.arguments
                    && selected
                        .requirement
                        .interface
                        .associated_types
                        .iter()
                        .all(|(id, ty)| interface.associated_types.get(id) == Some(ty))
                {
                    associated_interface = interface;
                }
            }
            let receiver_identity = Arc::new(
                TypeView::new(&selected.requirement.receiver, &owner, None)
                    .identity()
                    .ok_or_else(invalid)?,
            );
            let dictionary = self.alloc_operation_group(
                execution,
                vec![BoundOperation {
                    requirement_key: selected.requirement.clone(),
                    interface_key: associated_interface.clone(),
                    receiver_identity,
                    associated_interface,
                    slot,
                    requirement: selected.requirement.clone(),
                    owner,
                    target,
                    signature: selected.signature.clone(),
                }],
                protected,
            )?;
            let id = OperationId {
                group: dictionary.record().id(),
                member: 0,
            };
            protected
                .try_reserve(1)
                .map_err(|_| RuntimeError::resource_limit("operation preparation sources"))?;
            protected.push(MetadataSource::Operations(dictionary.source()));
            operations.push(dictionary.record(), id)?;
        }
        self.publish_operation_bindings(
            owner,
            environment_id,
            witnesses,
            operations.clone(),
            protected,
        )?;
        Ok(operations)
    }
}
