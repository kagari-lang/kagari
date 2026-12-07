//! Bind and execute construction capabilities without runtime implementation search.
use crate::{
    Runtime,
    error::RuntimeError,
    execution::roots::SessionId,
    execution_metadata::{application_key::TableBindingIdentity, managed::sources::MetadataSource},
    frame::types::{
        EnvironmentRecord, TypeEnvironment,
        bindings::AssociatedInterface,
        construction::{ConstructionBinding, ConstructionKey, ConstructionScope},
    },
    module::ExecutableModule,
    objects::calls::interface_binding,
};
use kagari_exec::{
    call_contracts::construction::evidence::{ConstructionSelection, ConstructionWitness},
    native_import::callables::NativeCallableApplication,
};
use kagari_types::ty::{Ty, TyKind};
use std::collections::BTreeMap;

pub(crate) struct ConstructionEvidence<'evidence> {
    pub(crate) operations: &'evidence [NativeCallableApplication],
    pub(crate) constructions: &'evidence [ConstructionWitness],
}

fn invalid() -> RuntimeError {
    RuntimeError::module_validation("generic construction capability")
}

impl Runtime {
    pub(crate) fn bind_constructions_in(
        &mut self,
        execution: SessionId,
        owner: &ExecutableModule,
        environment: Option<TypeEnvironment>,
        witnesses: &[ConstructionWitness],
        protected: &mut Vec<MetadataSource<'_>>,
    ) -> Result<ConstructionScope, RuntimeError> {
        let mut scope = self.construction_scope(owner, environment.as_ref(), protected)?;
        for (index, witness) in witnesses.iter().enumerate() {
            if index.is_multiple_of(1024) {
                self.resources.poll_execution()?;
            }
            let types = environment
                .as_ref()
                .map(|environment| environment.types.clone());
            let mut arguments = self.type_arguments(
                owner,
                types,
                &[
                    witness.requirement.receiver.clone(),
                    Ty::interface(witness.requirement.interface.clone()),
                ],
            )?;
            let interface = arguments.pop().ok_or_else(invalid)?;
            let receiver = arguments.pop().ok_or_else(invalid)?;
            let receiver_identity = receiver.identity(owner).ok_or_else(invalid)?;
            let interface_identity = interface.identity(owner).ok_or_else(invalid)?;
            let selection = match &witness.selection {
                ConstructionSelection::Declared {
                    implementation,
                    operations,
                    constructions,
                } => {
                    let environment = self.construction_dependencies(
                        execution,
                        owner,
                        environment.clone(),
                        ConstructionEvidence {
                            operations,
                            constructions,
                        },
                        protected,
                    )?;
                    Some(interface_binding(owner, implementation, environment)?)
                }
                ConstructionSelection::Interface => None,
            };
            let key = ConstructionKey {
                receiver: receiver_identity,
                interface: interface_identity,
                selection: selection.as_ref().map(|binding| TableBindingIdentity {
                    owner: binding.owner.key(),
                    table: binding.table,
                    arguments: binding.arguments.clone(),
                    environment: binding
                        .environment
                        .as_ref()
                        .map(|environment| environment.id),
                }),
            };
            // Lookup binders stay lexical, as do operation-provided associated
            // facts. The TypeArgument above separately owns the closed key.
            let resolve = |ty: &Ty| match &environment {
                Some(environment) => environment.types.resolve(ty),
                None => Ok(ty.clone()),
            };
            let TyKind::Trait(applied) =
                resolve(&Ty::interface(witness.requirement.interface.clone()))?.into_kind()
            else {
                return Err(invalid());
            };
            let mut outputs = BTreeMap::new();
            for member in applied.associated_types.keys() {
                outputs.insert(
                    member.clone(),
                    interface.derive(self, owner, |ty| {
                        let TyKind::Trait(interface) = ty.kind() else {
                            return None;
                        };
                        interface.associated_types.get(member).cloned()
                    })?,
                );
            }
            let associated = AssociatedInterface {
                lookup_scope: None,
                receiver: resolve(&witness.requirement.receiver)?,
                interface: applied,
                owner: owner.clone(),
                outputs,
            };
            scope.insert(ConstructionBinding {
                lookup_scope: None,
                key,
                owner: owner.clone(),
                selection,
                associated,
            });
        }
        Ok(scope)
    }

    /// Protect the closed evidence and its original providers until boxing.
    /// Immutable parent type facts and explicit executable edges retain provenance.
    pub(crate) fn construction_dependencies(
        &mut self,
        execution: SessionId,
        owner: &ExecutableModule,
        parent: Option<TypeEnvironment>,
        evidence: ConstructionEvidence<'_>,
        protected: &mut Vec<MetadataSource<'_>>,
    ) -> Result<Option<TypeEnvironment>, RuntimeError> {
        let ConstructionEvidence {
            operations,
            constructions,
        } = evidence;
        if operations.is_empty() && constructions.is_empty() {
            return Ok(parent);
        }
        let operations =
            self.bind_operations_in(execution, owner, parent.clone(), operations, protected)?;
        let constructions =
            self.bind_constructions_in(execution, owner, parent.clone(), constructions, protected)?;
        let mut environment = EnvironmentRecord::new(owner, vec![], vec![])?;
        environment.include(parent)?;
        environment.set_constructions(constructions);
        environment.extend_operations(operations);
        protected
            .try_reserve(1)
            .map_err(|_| RuntimeError::resource_limit("construction metadata sources"))?;
        let environment = self.alloc_environment(execution, environment, protected)?;
        protected.push(MetadataSource::Environment(environment.source()));
        Ok(Some(environment.facts().clone()))
    }
}
