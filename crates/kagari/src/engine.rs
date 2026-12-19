//! Engine configuration and sealed registration state.
pub(crate) mod builder;
pub(crate) mod input;
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
mod jit;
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
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari_codegen_cranelift::{CraneliftBackend, CraneliftBackendError};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari_runtime::compact::jit::JitPreparationError;
use kagari_runtime::compact::{CompactProviders, Engine};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use std::sync::Arc;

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

/// Configure synchronous execution to use Cranelift for eligible Compact bodies.
/// Ineligible bodies still use the interpreter unless the normal artifact entry
/// is explicitly required with [`Engine::require_jit_entry`]. Returns an error if
/// Cranelift cannot initialize a backend for this host.
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
pub fn with_jit(engine: Engine) -> Result<Engine, CraneliftBackendError> {
    let backend = CraneliftBackend::for_host()?;
    Ok(engine.with_jit(Arc::new(jit::CraneliftPreparation(backend))))
}

/// Configure the Compact JIT with optional graph optimizations disabled.
#[cfg(all(feature = "jit-unoptimized", not(target_family = "wasm")))]
pub fn with_unoptimized_jit(engine: Engine) -> Result<Engine, CraneliftBackendError> {
    let backend = CraneliftBackend::for_host_unoptimized()?;
    Ok(engine.with_jit(Arc::new(jit::CraneliftPreparation(backend))))
}

/// Opt into background Cranelift compilation for hot synchronous entries.
/// Cold or unsupported calls execute in the interpreter. Installation only
/// affects later entries. A required artifact entry forces eager preparation.
/// Returns an error if Cranelift or the worker cannot be initialized.
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
pub fn with_tiered_jit(engine: Engine) -> Result<Engine, JitPreparationError> {
    let backend = CraneliftBackend::for_host()
        .map_err(|error| JitPreparationError::Compile(error.to_string()))?;
    engine.with_tiered_jit(Arc::new(jit::CraneliftPreparation(backend)))
}

#[cfg(all(test, feature = "source"))]
mod tests;
