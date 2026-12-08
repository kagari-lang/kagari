//! Canonical source-free Compact embedding types.

pub(crate) mod engine;
pub(crate) mod program;
pub(crate) mod runtime;
pub(crate) mod value;

#[cfg(test)]
#[path = "../../tests/support/compact.rs"]
pub(super) mod compact_fixture;
#[cfg(test)]
mod tests;
