//! Checked authoring contracts for independent Runtime registrations.
use kagari_runtime::native::catalog::DeclarationCatalog;
use kagari_stdlib::portable;
use std::sync::LazyLock;

pub(crate) fn catalog() -> &'static DeclarationCatalog {
    static CATALOG: LazyLock<DeclarationCatalog> =
        LazyLock::new(|| portable::catalog(&Default::default()).unwrap());
    &CATALOG
}
