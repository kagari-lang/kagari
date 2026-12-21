//! Source-level application of the compiler-owned language contracts.
pub(crate) mod attributes;
pub(crate) mod items;
pub(crate) mod native;
pub mod semantics;
pub(crate) mod types;

/// Compiler-owned attribute names admitted by semantic analysis.
pub const SOURCE_ATTRIBUTES: &[&str] = &["meta", "lang"];
