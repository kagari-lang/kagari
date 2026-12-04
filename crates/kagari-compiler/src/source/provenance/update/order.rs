//! Deterministic authored inventory order, independent of allocation order.

use super::SourceEvidence;
use kagari_common::{
    cancellation::CancellationToken,
    identity::references::{DefinitionReferenceError, check_cancel},
};
use std::cmp::Ordering;

fn sort<T>(
    values: &mut [T],
    mut compare: impl FnMut(&T, &T) -> Result<Ordering, DefinitionReferenceError>,
) -> Result<(), DefinitionReferenceError> {
    let mut failure = None;
    values.sort_by(|left, right| match compare(left, right) {
        Ok(order) => order,
        Err(error) => {
            failure = Some(error);
            Ordering::Equal
        }
    });
    failure.map_or(Ok(()), Err)
}

impl SourceEvidence {
    /// Order inventory by resolved identity; local facts retain HIR traversal order.
    pub(in crate::source) fn canonical_order(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        sort(&mut self.bodies, |a, b| {
            check_cancel(cancel)?;
            Ok(a.declaration.cmp(&b.declaration))
        })?;
        sort(&mut self.initializers, |a, b| {
            check_cancel(cancel)?;
            Ok(a.declaration.cmp(&b.declaration))
        })
    }
}
