//! Native body projection and independent bundle admission for Compact.

use self::scalar::ProjectionError;
use kagari_base::cancellation::CancellationToken;

pub mod bundle;
pub mod jit;
pub mod scalar;
mod ssa;

fn check(cancel: &CancellationToken) -> Result<(), ProjectionError> {
    cancel.check().map_err(|_| ProjectionError::Cancelled)
}
