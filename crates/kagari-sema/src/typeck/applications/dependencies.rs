//! Declaration dependencies of concrete type applications. Selecting a proof
//! does not request a dynamic table, a callable body or a layout.
use super::application_contract;
use crate::{
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
            search::RootSearch,
        },
    },
    types::TypeSubstitution,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_types::ty::{Ty, TyKind};
use std::collections::BTreeSet;

impl CatalogView<'_> {
    /// Collect implementation owners for one checked application in this scope.
    /// The caller visits nested values separately. A structural argument (e.g.
    /// an array) may need a proof with no named reference in the applied type.
    /// Linked admission independently discharges all obligations.
    ///
    /// # Errors
    /// Returns cancellation or exhaustion of a bounded proof or substitution.
    pub fn application_proof_owners(
        &self,
        ty: &Ty,
        owners: &mut BTreeSet<ModuleIdentity>,
        limits: ImplementationSearchLimits,
        cancel: &CancellationToken,
    ) -> Result<(), ImplementationSearchError> {
        let (TyKind::Struct(instance)
        | TyKind::Enum(instance)
        | TyKind::NativeObject(instance)
        | TyKind::Trait(instance)) = ty.kind()
        else {
            return Ok(());
        };
        let Some((parameters, bounds)) = application_contract(self, ty, instance) else {
            return Ok(());
        };
        if bounds.is_empty() && instance.associated_types.is_empty() {
            return Ok(());
        }
        let substitution: TypeSubstitution = parameters
            .iter()
            .cloned()
            .zip(instance.arguments.iter().cloned())
            .collect();
        let search = ImplementationSearchContext {
            assumptions: &Default::default(),
            limits,
            cancel,
        };
        for (actual, required) in bounds {
            if matches!(actual.kind(), TyKind::SelfType(_)) {
                continue;
            }
            for constraint in required {
                RootSearch::new(self, search)?.record_application_owners(
                    owners,
                    actual,
                    constraint,
                    &substitution,
                    None,
                )?;
            }
        }
        if let TyKind::Trait(view) = ty.kind()
            && let Some(contract) = self.trait_(&view.declaration)
        {
            for (member, output) in &view.associated_types {
                for constraint in contract.associated_types.get(member).into_iter().flatten() {
                    RootSearch::new(self, search)?.record_application_owners(
                        owners,
                        output,
                        constraint,
                        &substitution,
                        Some(view),
                    )?;
                }
            }
        }
        Ok(())
    }
}
