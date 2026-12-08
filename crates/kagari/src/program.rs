//! Executable facade and explicit compiler preparation ownership.
#[cfg(all(feature = "aot-build", not(target_family = "wasm")))]
pub mod aot;
#[cfg(feature = "native")]
pub mod native;
