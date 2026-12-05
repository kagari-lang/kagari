//! Built-in executable contracts for independent Runtime registrations.
use kagari_runtime::native::catalog::DeclarationCatalog;
use std::sync::LazyLock;

pub(crate) fn catalog() -> &'static DeclarationCatalog {
    static CATALOG: LazyLock<DeclarationCatalog> = LazyLock::new(|| {
        DeclarationCatalog::default()
            .with_builtin_core(&Default::default())
            .unwrap()
    });
    &CATALOG
}
