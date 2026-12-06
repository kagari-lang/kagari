//! Canonical native bound merging over semantic types.
use crate::ty::{GenericBound, NominalTy, Ty, TyKind, substitution::TypeTransformError};
use kagari_base::cancellation::CancellationToken;
use std::collections::{BTreeMap, BTreeSet};

impl GenericBound {
    /// Merge repeated targets and constraints in canonical semantic order.
    /// Validates bounded type shapes without granting type-check evidence.
    /// Cancellation or invalid input returns an error before publishing any result.
    pub fn normalize(
        bounds: impl IntoIterator<Item = Self>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Self>, TypeTransformError> {
        let mut merged = BTreeMap::<Ty, BTreeSet<NominalTy>>::new();
        for bound in bounds {
            bound.ty.canonical_cmp(&bound.ty, cancel)?;
            let constraints = merged.entry(bound.ty.clone()).or_default();
            for mut constraint in bound.constraints {
                cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
                let original = Ty::interface(constraint.clone());
                original.canonical_cmp(&original, cancel)?;
                constraint.remove_identity_outputs(&bound.ty);
                constraints.insert(constraint);
            }
        }
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        merged
            .into_iter()
            .map(|(ty, constraints)| {
                cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
                Ok(Self {
                    ty,
                    constraints: constraints.into_iter().collect(),
                })
            })
            .collect()
    }
}

impl NominalTy {
    /// Remove tautologies such as `Item = <R as I>::Item` for receiver R.
    /// Other equalities, including recursive expansions, remain unchanged.
    pub fn remove_identity_outputs(&mut self, receiver: &Ty) {
        let identities = self
            .associated_types
            .iter()
            .filter_map(|(member, ty)| {
                let TyKind::Projection {
                    receiver: owner,
                    interface,
                    member: output,
                    arguments: own,
                } = ty.kind()
                else {
                    return None;
                };
                (owner.as_ref() == receiver
                    && interface.declaration == self.declaration
                    && interface.arguments == self.arguments
                    && output == member
                    && own.is_empty()
                    && interface
                        .associated_types
                        .iter()
                        .all(|(id, value)| self.associated_types.get(id) == Some(value)))
                .then(|| member.clone())
            })
            .collect::<BTreeSet<_>>();
        self.associated_types
            .retain(|member, _| !identities.contains(member));
    }

    /// Deduplicate bounded constraints in canonical order without granting linked evidence.
    pub fn normalize_bounds(
        constraints: impl IntoIterator<Item = Self>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Self>, TypeTransformError> {
        let mut unique = BTreeSet::new();
        for constraint in constraints {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            let ty = Ty::interface(constraint.clone());
            ty.canonical_cmp(&ty, cancel)?;
            unique.insert(constraint);
        }
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        Ok(unique.into_iter().collect())
    }
}
