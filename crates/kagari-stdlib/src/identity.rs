//! Canonical lookup names for standard declarations. Names do not grant ownership.
use crate::namespaces;
use kagari_common::identity::{DefinitionKind, definition::DefinitionId as DeclarationName};

/// Build an explicit foundation registration identity. This creates no declaration
/// and grants no language semantics; consumers must resolve its checked record.
pub fn trait_id(name: &str) -> DeclarationName {
    DeclarationName::root(namespaces::trait_owner(name))
        .and_then(|root| root.child(DefinitionKind::Trait, name, 0))
        .expect("bundled trait declaration fits")
}

/// Build an exact external query for a canonical bundled type declaration.
/// Callers still resolve its registered contract in an explicit scope.
pub fn type_id(name: &str, kind: DefinitionKind) -> DeclarationName {
    DeclarationName::root(namespaces::type_owner(name))
        .and_then(|root| root.child(kind, name, 0))
        .expect("bundled type declaration fits")
}
