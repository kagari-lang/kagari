//! Engine configuration and sealed registration state.
#[cfg(feature = "source")]
pub mod packages;

#[cfg(feature = "source")]
#[doc(hidden)]
pub mod bundled_image;
#[cfg(feature = "source")]
pub mod source;
#[cfg(feature = "source")]
pub mod source_bindings;
#[cfg(feature = "source")]
mod source_providers;
use crate::error::EmbeddingError;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{CompactProviders, Engine};

/// Install the trusted embedded Core and Alloc providers without source support.
pub fn core_engine(cancel: &CancellationToken) -> Result<Engine, EmbeddingError> {
    CompactProviders::core(cancel)
        .map(CompactProviders::into_engine)
        .map_err(|error| {
            if cancel.check().is_err() {
                EmbeddingError::Cancelled
            } else {
                EmbeddingError::Registration { error }
            }
        })
}

#[cfg(all(test, feature = "source"))]
mod tests;
