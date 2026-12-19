//! A successor must implement every independently callable application from
//! the base. Since each admitted graph is a superset, retaining its keys also
//! covers all earlier generations without retaining code or replaying proofs.

#[cfg(test)]
mod tests;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{evidence::Demands, verify::VerifiedCompactProgram};
use kagari_exec::updates::limits::{Budget, UpdateError};
use std::collections::HashSet;

use super::{LinkError, statics::StaticReloadEvidence};

pub(super) fn error(error: UpdateError) -> LinkError {
    match error {
        UpdateError::Cancelled => LinkError::Cancelled,
        other => LinkError::RetainedDemand(other),
    }
}

/// F6 and B3 use one budget for the whole reload contract. Never retain
/// a partial set of obligations or mask cancellation or a staging failure.
pub(super) fn capture(
    product: &VerifiedCompactProgram,
    base: Option<&Demands>,
    cancel: &CancellationToken,
) -> Result<(Demands, StaticReloadEvidence), LinkError> {
    let mut budget = Budget::new(Default::default(), cancel).map_err(error)?;
    let captured = collect(product, base, &mut budget).and_then(|demands| {
        StaticReloadEvidence::capture(product, &mut budget).map(|cells| (demands, cells))
    });
    match captured {
        Err(
            LinkError::RetainedDemand(UpdateError::LimitExceeded)
            | LinkError::InitializerEvidence(UpdateError::LimitExceeded),
        ) if base.is_none() => {
            budget.check().map_err(error)?;
            Ok(Default::default())
        }
        result => result,
    }
}

/// Body signatures and slots, layout contents, parent/target selection, binding
/// contracts, and static cells have their own exact checks during staging.
fn collect(
    product: &VerifiedCompactProgram,
    base: Option<&Demands>,
    budget: &mut Budget<'_>,
) -> Result<Demands, LinkError> {
    let Some(next) = Demands::capture(product, budget).map_err(error)? else {
        return if base.is_some() {
            Err(LinkError::MissingReloadContract)
        } else {
            Ok(Demands::default())
        };
    };
    if let Some(prior) = base {
        let mut native = HashSet::new();
        for item in &next.imports {
            budget.visit().map_err(error)?;
            native.insert(item);
        }
        let mut rows = HashSet::new();
        for (_, item) in &next.dispatch {
            budget.visit().map_err(error)?;
            rows.insert(item);
        }
        let mut types = HashSet::new();
        for ty in &next.layouts {
            budget.visit().map_err(error)?;
            types.insert(ty);
        }
        for import in &prior.imports {
            budget.visit().map_err(error)?;
            if !native.contains(import) {
                return Err(error(UpdateError::MissingNative(import.instance.clone())));
            }
        }
        for (_, row) in &prior.dispatch {
            budget.visit().map_err(error)?;
            if !rows.contains(row) {
                return Err(error(UpdateError::MissingCoverage));
            }
        }
        for ty in &prior.layouts {
            budget.visit().map_err(error)?;
            if !types.contains(ty) {
                return Err(error(UpdateError::MissingCoverage));
            }
        }
    }
    Ok(next)
}
