//! Canonical semantic ordering over bounded types and context-free identities.
use crate::ty::{Ty, shape, substitution::TypeTransformError};
use kagari_common::cancellation::CancellationToken;
use std::cmp::Ordering;

impl Ty {
    /// Compare in semantic order, checking both input shapes even if an early field differs.
    pub fn canonical_cmp(
        &self,
        other: &Self,
        cancel: &CancellationToken,
    ) -> Result<Ordering, TypeTransformError> {
        for ty in [self, other] {
            shape::validate(ty, Some(cancel)).map_err(|error| match error {
                TypeTransformError::InvalidContract => TypeTransformError::LimitExceeded,
                error => error,
            })?;
        }
        // Ty's variant/field order and DefinitionId's path order are canonical.
        let order = self.cmp(other);
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        Ok(order)
    }
}
