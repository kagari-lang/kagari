//! Symbolic type references required by language contracts.
//! These are declaration identities, not type shapes or runtime discriminants.
//! Consumers must resolve and validate the actual installed declarations/layouts.
use crate::ty::{NominalTy, Ty};
use kagari_common::identity::{
    DefinitionKind, ModuleIdentity,
    definition::DefinitionId as DeclarationName,
    table::{DefinitionId, DefinitionTable},
};
use std::sync::LazyLock;

/// Match an external symbolic query against an ID in its retained scope.
pub fn matches(id: &DefinitionId, expected: &DeclarationName, table: &DefinitionTable) -> bool {
    let Ok(view) = table.resolve(*id) else {
        return false;
    };
    if view.module() != expected.module() {
        return false;
    }
    match (view.last(), expected.depth()) {
        (None, 0) => true,
        (Some(segment), 1) => {
            Some(segment.kind) == expected.kind()
                && Some(segment.name) == expected.name()
                && Some(segment.occurrence) == expected.occurrence()
                && view.segments().nth(1).is_none()
        }
        (Some(_), 2..) => view.segments().eq(expected.segments()),
        _ => false,
    }
}

fn core_type(module: &str, name: &str, kind: DefinitionKind) -> DeclarationName {
    let module = ModuleIdentity::new("kagari-core", [module]).expect("fixed core type module path");
    DeclarationName::root(module)
        .and_then(|root| root.child(kind, name, 0))
        .expect("fixed core type declaration name")
}

/// The type constructed by async functions and blocks, regardless of imports.
pub fn future_declaration() -> DeclarationName {
    static NAME: LazyLock<DeclarationName> =
        LazyLock::new(|| core_type("future", "Future", DefinitionKind::NativeType));
    NAME.clone()
}

fn applied(table: &DefinitionTable, name: &DeclarationName, arguments: Vec<Ty>) -> Option<Ty> {
    Some(Ty::Enum(NominalTy {
        declaration: table.lookup(name)?,
        arguments,
        associated_types: Default::default(),
    }))
}

pub fn option_declaration() -> DeclarationName {
    static NAME: LazyLock<DeclarationName> =
        LazyLock::new(|| core_type("option", "Option", DefinitionKind::Enum));
    NAME.clone()
}

pub fn result_declaration() -> DeclarationName {
    static NAME: LazyLock<DeclarationName> =
        LazyLock::new(|| core_type("result", "Result", DefinitionKind::Enum));
    NAME.clone()
}

pub fn ordering_declaration() -> DeclarationName {
    static NAME: LazyLock<DeclarationName> =
        LazyLock::new(|| core_type("cmp", "Ordering", DefinitionKind::Enum));
    NAME.clone()
}

pub fn bound_declaration() -> DeclarationName {
    static NAME: LazyLock<DeclarationName> =
        LazyLock::new(|| core_type("ops", "Bound", DefinitionKind::Enum));
    NAME.clone()
}

/// Iterator.next's declared result constructor in the supplied scope.
/// Returns None when the nominal core declaration has not been registered.
pub fn option(table: &DefinitionTable, item: Ty) -> Option<Ty> {
    applied(table, &option_declaration(), vec![item])
}

/// Checked conversion result constructor in the supplied scope.
/// Returns None when the nominal core declaration has not been registered.
pub fn result(table: &DefinitionTable, value: Ty, error: Ty) -> Option<Ty> {
    applied(table, &result_declaration(), vec![value, error])
}

pub fn control_flow_declaration() -> DeclarationName {
    static NAME: LazyLock<DeclarationName> =
        LazyLock::new(|| core_type("ops", "ControlFlow", DefinitionKind::Enum));
    NAME.clone()
}

/// Core enum declarations with conditional member comparison and hashing.
/// User enum shapes never imply these protocols; explicit implementations win.
pub fn member_comparison(id: &DefinitionId, table: &DefinitionTable) -> bool {
    [
        option_declaration(),
        result_declaration(),
        ordering_declaration(),
        bound_declaration(),
        control_flow_declaration(),
    ]
    .iter()
    .any(|declaration| matches(id, declaration, table))
}
