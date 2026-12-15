//! Structural HIR, AST lowering, authored declaration identities and the module graph.
//!
//! [`lower::LoweredModule`] retains source and structural HIR. The [`imports::ModuleGraph`]
//! publishes immutable module scopes and exact declaration references without resolving body
//! names or checking types; those facts are owned by `kagari-sema`.

pub mod collections;
pub mod hir;
pub mod host_declarations;
pub mod imports;
pub mod lower;

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support;

#[cfg(test)]
mod tests;
