//! Materialize the concrete iterator witness used by an erased dynamic result.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_sema::{
    aggregates::implementations::ImplementationSearchLimits,
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_types::{
    language::Protocol,
    ty::{Ty, TyKind},
};

impl InstancePlanner<'_> {
    pub(super) fn require_iterator_view(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<(), MirLoweringError> {
        let Some(contract) = self.catalog.implementation_signature(declaration) else {
            return Ok(());
        };
        if contract.trait_type.declaration != Protocol::Iterable.definition()
            || contract.generic_params.len() != arguments.len()
        {
            return Ok(());
        }
        let substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .collect();
        let mut interface = contract.trait_type.substitute(&substitution);
        let receiver = contract.for_type.substitute(&substitution);
        let output = self
            .catalog
            .trait_(&interface.declaration)
            .and_then(|signature| {
                signature
                    .associated_types
                    .keys()
                    .find(|id| id.name() == Some("Iter"))
            })
            .ok_or(MirLoweringError::MissingBinding(
                "registered associated member",
            ))?;
        let Some(iterator) = interface.associated_types.remove(output) else {
            return Ok(());
        };
        let invalid = || MirLoweringError::MissingBinding("dynamic iterator result witness");
        let view = self
            .catalog
            .interface_closure(&interface, &receiver, &self.options.cancel)
            .map_err(|_| invalid())?
            .remove(0);
        let Some(TyKind::Trait(bound)) = (view.associated_types.get(output)).map(Ty::kind) else {
            return Err(invalid());
        };
        if iterator == Ty::interface(bound.clone()) {
            return Ok(());
        }
        let (implementation, arguments) = self
            .catalog
            .concrete_interface_implementation(
                bound,
                &iterator,
                &Default::default(),
                ImplementationSearchLimits {
                    max_checks: 100_000,
                    max_depth: 64,
                },
                &self.options.cancel,
            )
            .map_err(|_| invalid())?
            .ok_or_else(invalid)?;
        self.record_interface(&implementation, &arguments, span)?;
        if self.owns(&implementation) {
            let contract = self
                .catalog
                .implementation_signature(&implementation)
                .ok_or_else(invalid)?;
            for method in self.catalog.implementation_methods(contract) {
                self.enqueue_interface_method(&method, &arguments, span)?;
            }
        }
        Ok(())
    }
}
