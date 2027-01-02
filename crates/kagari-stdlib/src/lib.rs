//! Authored standard providers and their separately installed Rust adapters.
#[cfg(feature = "collections")]
mod collections;
#[cfg(feature = "debug")]
mod debug;
#[cfg(feature = "digest")]
mod digest;
#[cfg(feature = "json")]
mod json;
#[cfg(feature = "math")]
mod math;
#[cfg(feature = "random")]
mod random;

#[cfg(feature = "source")]
pub mod documents;
pub mod identity;
pub mod io;
#[cfg(feature = "log")]
pub mod log;
pub mod namespaces;
pub mod portable;
pub mod selection;
pub mod source;

#[cfg(all(test, feature = "math"))]
mod authored_standard;
#[cfg(all(test, feature = "full"))]
mod tests;
