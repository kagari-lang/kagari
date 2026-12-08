//! Source-free composition of a staged Compact Core engine.

use crate::error::EmbeddingError;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{CompactProviders, Engine},
    native::bundled::installation::compact as installation,
};

/// Verify a trusted staged Core bytecode/map pair and install its Core/Alloc providers.
/// No SDK feature, source session, or legacy Core image is needed at execution time.
/// The map checks correspondence, not the identity of the publisher.
pub fn staged_core_engine(
    core: (&[u8], &str),
    cancel: &CancellationToken,
) -> Result<Engine, EmbeddingError> {
    installation::install(core, None, cancel)
        .map(CompactProviders::into_engine)
        .map_err(|error| {
            if cancel.check().is_err() {
                EmbeddingError::Cancelled
            } else {
                EmbeddingError::Registration { error }
            }
        })
}
