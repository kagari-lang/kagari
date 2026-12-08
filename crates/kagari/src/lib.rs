//! Host-facing SDK with independent source and native compilation features.
//!
//! Disable default features for artifact-only loading and interpreter execution.
//! `source` adds analysis and artifact emission. `native` adds trusted backend
//! integration for verified Compact products. Defaults enable both. Concrete
//! native backends are supplied by the host and are not production dependencies.
//! `web` supplies browser/Worker timing on wasm32-unknown-unknown independently
//! of `source`. Browser products do not support dynamic-library AOT loading.
#[cfg(all(target_family = "wasm", feature = "aot-load"))]
compile_error!("Kagari AOT dynamic-library loading/building is unsupported on WASM targets");

#[cfg(all(feature = "aot-load", not(target_family = "wasm")))]
pub mod aot;
#[cfg(test)]
mod context;
#[cfg(feature = "source")]
pub mod declaration_export;
pub mod engine;
pub mod error;
pub mod program;
#[cfg(test)]
mod runtime;
#[cfg(all(test, feature = "source"))]
mod update;

pub use kagari_runtime::compact::{
    AsyncFunc, Engine, HostPackage, Program, Runtime, SharedProgram, TypedFunc,
};

#[cfg(feature = "source")]
use crate::error::EmbeddingError;

#[cfg(feature = "source")]
pub type CompileResult<T> = Result<T, EmbeddingError>;
#[cfg(all(test, feature = "source"))]
use kagari_bytecode::artifact::KbcArtifact;

#[cfg(all(test, feature = "source"))]
pub(crate) type BytecodeArtifact = KbcArtifact;

#[cfg(test)]
mod test_support;
