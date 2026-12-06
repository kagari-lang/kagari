//! Select admitted associated constants after applying an instance's type arguments.

use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_sema::{
    aggregates::implementations::ImplementationSearchLimits,
    resolver::resolved::ResolvedName,
    typeck::{GenericBounds, scalar::ScalarValue, table::ResolvedAssociatedConst},
    types::TypeSubstitution,
};
use kagari_types::ty::{Ty, TyKind};

impl InstancePlanner<'_> {
    pub fn constant(&self, declaration: &DefinitionId) -> Option<ScalarValue> {
        let module = self.declaration_module(declaration)?;
        let ResolvedName::Const(id) = module
            .environment()
            .declarations()
            .definition_target(declaration)?
        else {
            return None;
        };
        module
            .environment()
            .local_constant(id)
            .map(|constant| constant.value.clone())
    }

    /// Apply an admitted associated constant selection in the current instance.
    pub fn associated_constant(
        &self,
        fact: &ResolvedAssociatedConst,
        substitution: &TypeSubstitution,
        bounds: &GenericBounds,
        span: Span,
    ) -> Result<ScalarValue, MirLoweringError> {
        let Some(interface) = &fact.interface else {
            return self
                .constant(&fact.member)
                .ok_or(MirLoweringError::MissingBinding(
                    "checked inherent constant",
                ));
        };
        let types = self.arguments(
            &[fact.receiver.clone(), Ty::interface(interface.clone())],
            substitution,
            span,
        )?;
        let TyKind::Trait(interface) = types[1].kind() else {
            return Err(MirLoweringError::MissingBinding("constant trait"));
        };
        let (implementation, _) = self
            .catalog
            .concrete_interface_implementation(
                interface,
                &types[0],
                bounds,
                ImplementationSearchLimits {
                    max_checks: self.options.max_type_nodes,
                    max_depth: self.options.max_type_depth,
                },
                &self.options.cancel,
            )?
            .ok_or(MirLoweringError::MissingBinding("constant implementation"))?;
        let declaration = self
            .catalog
            .implementation_constant(&implementation, &fact.member)
            .ok_or(MirLoweringError::MissingBinding("constant definition"))?;
        self.constant(declaration)
            .ok_or(MirLoweringError::MissingBinding(
                "checked associated constant",
            ))
    }
}
