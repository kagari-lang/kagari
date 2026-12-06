//! Lexical call facts belong to a linked member and an exact environment identity.
#[cfg(feature = "execution-diagnostics")]
use crate::diagnostics::{self, Event};
use kagari_types::ty::{NominalTy, Ty, TyKind};

use crate::{
    Runtime,
    error::RuntimeError,
    execution::roots::SessionId,
    execution_metadata::{
        MetadataEdge, application_key::ApplicationArguments, groups::OperationId,
        managed::sources::MetadataSource,
    },
    frame::types::{
        TypeEnvironment, arguments::TypeArgument, compatibility::TypeView,
        operations::OperationBindings,
    },
    module::{ExecutableModule, linked_execution::calls::LinkedCall},
};
use kagari_exec::{call_contracts::interface::InterfaceCallContract, ids::FunctionRef};
use std::{slice, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct InterfaceCallSite {
    pub(crate) function: FunctionRef,
    pub(crate) ordinal: usize,
}

/// These facts contain no receiver value and do not own a host root. Witness
/// edges participate in the linked program's bounded descriptor retention.
#[derive(Debug)]
pub(crate) struct ScopedInterfaceCall {
    pub(crate) interface: TypeArgument,
    pub(crate) arguments: ApplicationArguments,
    pub(crate) operations: OperationBindings,
    pub(crate) operation: Option<OperationId>,
    pub(crate) slot: usize,
}

impl ScopedInterfaceCall {
    pub(crate) fn interface_type(&self) -> &NominalTy {
        let TyKind::Trait(interface) = self.interface.ty().kind() else {
            unreachable!("prepared interface type");
        };
        interface
    }

    pub(crate) fn trace<'a, E>(
        &'a self,
        visit: &mut (impl FnMut(MetadataEdge<'a>) -> Result<(), E> + ?Sized),
    ) -> Result<(), E> {
        self.operations.trace_metadata(visit)?;
        self.arguments.constructions().trace(visit)?;
        if let Some(operation) = self.operation {
            visit(MetadataEdge::Operation(operation))?;
        }
        Ok(())
    }
}

impl Runtime {
    pub(crate) fn prepare_scoped_interface_call(
        &mut self,
        execution: SessionId,
        owner: &ExecutableModule,
        environment: TypeEnvironment,
        site: InterfaceCallSite,
        protected: &mut Vec<MetadataSource<'_>>,
    ) -> Result<Arc<ScopedInterfaceCall>, RuntimeError> {
        self.validate_executable_module(owner)?;
        let scope = environment.id;
        self.validate_environment_in(protected, &environment)?;
        if let Some(prepared) = self.modules.interface_call(owner, scope, site)
            && self.interface_call_is_protected(protected, &prepared)?
        {
            return Ok(prepared);
        }
        let invalid = || RuntimeError::module_validation("invalid linked interface contract");
        let links = self
            .modules
            .linked_function(owner, site.function, Some(scope))
            .ok_or_else(invalid)?;
        let Some(LinkedCall::Interface { contract, .. }) = links.call_contract(site.ordinal) else {
            return Err(invalid());
        };
        let prepared =
            self.build_interface_call(execution, owner, Some(environment), contract, protected)?;
        self.publish_interface_call(owner, scope, site, prepared.clone(), protected)?;
        Ok(prepared)
    }

    pub(crate) fn build_interface_call(
        &mut self,
        execution: SessionId,
        owner: &ExecutableModule,
        environment: Option<TypeEnvironment>,
        contract: &InterfaceCallContract,
        protected: &mut Vec<MetadataSource<'_>>,
    ) -> Result<Arc<ScopedInterfaceCall>, RuntimeError> {
        #[cfg(feature = "execution-diagnostics")]
        diagnostics::record(Event::InterfaceCallPreparation);
        let invalid = || RuntimeError::module_validation("generic call operation environment");
        let types = environment
            .as_ref()
            .map(|environment| environment.types.clone());
        let interface = self
            .type_arguments(
                owner,
                types.clone(),
                slice::from_ref(&Ty::interface(contract.interface.clone())),
            )?
            .pop()
            .ok_or_else(invalid)?;
        let TyKind::Trait(interface_type) = interface.ty().kind() else {
            return Err(invalid());
        };
        let operation = if let Some(receiver) = &contract.receiver {
            let environment = environment.as_ref().ok_or_else(invalid)?;
            let receiver = TypeView::new(receiver, owner, Some(environment.types.as_ref()))
                .identity()
                .ok_or_else(invalid)?;
            Some(
                self.environment_snapshot_in(protected, environment)?
                    .operation_slot(&receiver, interface_type, contract.method_slot)
                    .ok_or_else(invalid)?,
            )
        } else {
            None
        };
        let arguments = ApplicationArguments::new(
            owner,
            self.type_arguments(owner, types, &contract.arguments)?,
            self.bind_constructions_in(
                execution,
                owner,
                environment.clone(),
                &contract.constructions,
                protected,
            )?,
        )?;
        let operations = self.bind_operations_in(
            execution,
            owner,
            environment,
            &contract.operations,
            protected,
        )?;
        let prepared = Arc::new(ScopedInterfaceCall {
            interface,
            arguments,
            operations,
            operation,
            slot: contract.method_slot as usize,
        });
        Ok(prepared)
    }
}
