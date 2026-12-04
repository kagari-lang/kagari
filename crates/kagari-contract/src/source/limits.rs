//! Aggregate type work is bounded in addition to each type's existing wire shape limit.
use crate::{decode_limits::MAX_TABLE_RECORDS, source::MAX_SOURCE_BYTES};
use kagari_common::{
    cancellation::CancellationToken, identity::references::DefinitionReferenceError,
};
use kagari_types::ty::{Ty, substitution::TypeTransformError};

pub(super) fn charge_type(
    ty: &Ty,
    bytes: &mut usize,
    nodes: &mut usize,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    let count = ty
        .wire_node_count(Some(cancel))
        .map_err(|error| match error {
            TypeTransformError::Cancelled => DefinitionReferenceError::Cancelled,
            _ => DefinitionReferenceError::LimitExceeded,
        })?;
    charge_records(count, bytes, nodes)
}

pub(super) fn charge_records(
    count: usize,
    bytes: &mut usize,
    nodes: &mut usize,
) -> Result<(), DefinitionReferenceError> {
    // Conservative allowance for each node tag, references and container metadata.
    *nodes = nodes.saturating_add(count);
    *bytes = bytes.saturating_add(count.saturating_mul(64));
    if *nodes > MAX_TABLE_RECORDS || *bytes > MAX_SOURCE_BYTES {
        return Err(DefinitionReferenceError::LimitExceeded);
    }
    Ok(())
}
