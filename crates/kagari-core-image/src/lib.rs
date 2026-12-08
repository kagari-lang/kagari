//! Shared source-free executable evidence for the built-in core and alloc providers.

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::artifact::{CompactArtifact, provider};
use kagari_exec::declarations::executable::ExecutableModule;
use std::sync::LazyLock;

const IMAGE: &[u8] = include_bytes!("../core.kbc");

/// Bundled Compact artifact and the selector map generated with it.
pub const PAIR: (&[u8], &str) = (IMAGE, include_str!("../core.map"));

/// Callback-free Core and Alloc provider contracts from the verified Compact image.
pub fn evidence() -> Result<&'static [ExecutableModule], &'static str> {
    static EVIDENCE: LazyLock<Result<Vec<ExecutableModule>, String>> = LazyLock::new(load_evidence);
    EVIDENCE.as_deref().map_err(String::as_str)
}

fn load_evidence() -> Result<Vec<ExecutableModule>, String> {
    let cancel = CancellationToken::default();
    let artifact =
        CompactArtifact::from_bytes(IMAGE, &cancel).map_err(|error| error.to_string())?;
    if artifact.source_package().is_some() {
        return Err("bundled Core image must not carry source text".into());
    }
    let product = artifact.program();
    let owners = product
        .program()
        .modules
        .iter()
        .map(|module| &module.identity)
        .filter(|owner| owns(owner));
    provider::project(product, owners, &cancel).map_err(|error| error.to_string())
}

/// Whether this module belongs to one of the two bundled foundation packages.
pub fn owns(module: &ModuleIdentity) -> bool {
    matches!(module.package().as_str(), "kagari-core" | "kagari-alloc")
}
