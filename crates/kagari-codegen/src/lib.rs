//! Native compilation consumes checked executable facts and immutable ABI/link descriptions.
pub mod compact;
pub mod diagnostic;
pub mod object;
pub mod ssa;
use kagari_exec::abi::native::{BackendId, BackendTarget};

/// Complete code-generation identity for reuse across runtime installations.
/// Backends expose every setting affecting generated code in `options`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BackendConfiguration {
    pub backend: BackendId,
    pub target: BackendTarget,
    pub options: Vec<(String, String)>,
}
