//! Checked catalogs for independent Runtime registrations.
use crate::{identity, portable};
use kagari_common::identity::DefinitionKind;
use kagari_runtime::native::{
    catalog::DeclarationCatalog,
    types::{TraitRef, TypeRef},
};
use std::sync::LazyLock;

pub(crate) fn seed() -> DeclarationCatalog {
    DeclarationCatalog::default()
        .with_builtin_core(&Default::default())
        .unwrap()
}

pub(crate) fn catalog() -> &'static DeclarationCatalog {
    static CATALOG: LazyLock<DeclarationCatalog> =
        LazyLock::new(|| portable::catalog(&Default::default()).unwrap());
    &CATALOG
}

pub(crate) fn trait_ref(name: &str) -> TraitRef {
    catalog()
        .trait_reference(&identity::trait_id(name))
        .unwrap()
}

pub(crate) fn enum_ref(name: &str) -> TypeRef {
    catalog()
        .type_reference(&identity::type_id(name, DefinitionKind::Enum))
        .unwrap()
}
