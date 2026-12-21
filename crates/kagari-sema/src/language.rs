//! Source-level application of the compiler-owned language contracts.
use kagari_types::language::Protocol;

pub(crate) mod attributes;
pub(crate) mod items;
pub(crate) mod native;
pub mod semantics;
pub(crate) mod types;

/// Compiler-owned attribute names admitted by semantic analysis.
pub const SOURCE_ATTRIBUTES: &[&str] = &["meta", "lang", "derive"];

/// Protocol names accepted in a derive list, in canonical implementation order.
pub const DERIVABLE: [Protocol; 4] = [
    Protocol::Debug,
    Protocol::PartialEq,
    Protocol::Eq,
    Protocol::Hash,
];
