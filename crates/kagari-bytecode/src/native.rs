//! Native body projection and independent bundle admission for Compact.

use self::scalar::ProjectionError;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::roots::LocalRoots;
use std::{collections::HashSet, sync::Arc};

pub mod bundle;
pub mod jit;
pub mod scalar;
mod ssa;

fn check(cancel: &CancellationToken) -> Result<(), ProjectionError> {
    cancel.check().map_err(|_| ProjectionError::Cancelled)
}

/// Temporary only during one verified batch. The map is independent
/// of function identity once the local count and all runs match.
/// The owning bodies keep their Arcs even if sharing is unavailable.
#[derive(Default)]
struct RootMaps(HashSet<Arc<LocalRoots>>);

impl RootMaps {
    fn share(&mut self, map: &mut Arc<LocalRoots>) {
        if let Some(existing) = self.0.get(map) {
            *map = Arc::clone(existing);
        } else if self.0.try_reserve(1).is_ok() {
            self.0.insert(Arc::clone(map));
        }
    }
}
