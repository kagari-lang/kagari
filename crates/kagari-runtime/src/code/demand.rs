//! A successor must implement every independently callable application from
//! the base. Since each admitted graph is a superset, retaining its keys also
//! covers all earlier generations without retaining code or replaying proofs.

#[cfg(test)]
mod tests;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{evidence::Demands, verify::VerifiedCompactProgram};
use kagari_exec::updates::UpdateError;
use std::collections::HashSet;

use super::{LinkError, statics::StaticReloadEvidence};

pub(super) fn error(error: UpdateError) -> LinkError {
    match error {
        UpdateError::Cancelled => LinkError::Cancelled,
        other => LinkError::RetainedDemand(other),
    }
}

/// Stage complete F6 and B3 obligations before exposing any reload state.
pub(super) fn capture(
    product: &VerifiedCompactProgram,
    base: Option<&Demands>,
    cancel: &CancellationToken,
) -> Result<(Demands, StaticReloadEvidence), LinkError> {
    let demands = collect(product, base, cancel)?;
    let cells = StaticReloadEvidence::capture(product, cancel)?;
    Ok((demands, cells))
}

/// Body signatures and slots, layout contents, parent/target selection, binding
/// contracts, and static cells have their own exact checks during staging.
fn collect(
    product: &VerifiedCompactProgram,
    base: Option<&Demands>,
    cancel: &CancellationToken,
) -> Result<Demands, LinkError> {
    let Some(next) = Demands::capture(product, cancel).map_err(error)? else {
        return if base.is_some() {
            Err(LinkError::MissingReloadContract)
        } else {
            Ok(Demands::default())
        };
    };
    if let Some(prior) = base {
        let mut native = HashSet::new();
        for item in &next.imports {
            cancel.check().map_err(|cause| error(cause.into()))?;
            native.insert(item);
        }
        let mut rows = HashSet::new();
        for (_, item) in &next.dispatch {
            cancel.check().map_err(|cause| error(cause.into()))?;
            rows.insert(item);
        }
        let mut types = HashSet::new();
        for ty in &next.layouts {
            cancel.check().map_err(|cause| error(cause.into()))?;
            types.insert(ty);
        }
        for import in &prior.imports {
            cancel.check().map_err(|cause| error(cause.into()))?;
            if !native.contains(import) {
                return Err(error(UpdateError::MissingNative(import.instance.clone())));
            }
        }
        for (_, row) in &prior.dispatch {
            cancel.check().map_err(|cause| error(cause.into()))?;
            if !rows.contains(row) {
                return Err(error(UpdateError::MissingCoverage));
            }
        }
        for ty in &prior.layouts {
            cancel.check().map_err(|cause| error(cause.into()))?;
            if !types.contains(ty) {
                return Err(error(UpdateError::MissingCoverage));
            }
        }
    }
    Ok(next)
}
