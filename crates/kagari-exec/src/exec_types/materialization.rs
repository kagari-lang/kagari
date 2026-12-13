//! Verify inherited Script method placements against their canonical declarations.

use crate::{
    exec_types::{ConcreteFunctionIdentity, InterfaceTable},
    updates::SourceRecord,
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::substitution::TypeTransformError;
use std::collections::HashMap;

/// Check internal source/body association for ordinary placements. This is not an
/// independent semantic oracle: installed library bodies authenticate inherited Script
/// implementations at execution linking, outside the untrusted product.
pub fn script_bodies<'a>(
    tables: impl IntoIterator<Item = &'a InterfaceTable>,
    functions: impl IntoIterator<Item = &'a ConcreteFunctionIdentity>,
    sources: &[SourceRecord],
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError> {
    let mut authored = HashMap::new();
    for source in sources {
        for body in &source.bodies {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            if authored
                .insert(body, source.declaration.clone())
                .is_some_and(|previous| previous != source.declaration)
            {
                return Err(TypeTransformError::InvalidContract);
            }
        }
    }
    let mut placed = HashMap::<_, Vec<_>>::new();
    for identity in functions {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        placed
            .entry(identity.declaration.clone())
            .or_default()
            .push(identity);
    }
    for table in tables {
        for origin in &table.method_origins {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            for identity in placed.get(&origin.placement).into_iter().flatten() {
                if authored.get(identity) != Some(&origin.authored) {
                    return Err(TypeTransformError::InvalidContract);
                }
            }
        }
    }
    Ok(())
}
