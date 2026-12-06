//! Symbolic type references required by language contracts.
//! These are declaration identities, not type shapes or runtime discriminants.
//! Consumers must resolve and validate the actual installed declarations/layouts.
use crate::ty::{NominalTy, Ty};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use std::sync::LazyLock;

/// Match an exact declaration identity. This does not check membership.
pub fn matches(id: &DefinitionId, expected: &DefinitionId) -> bool {
    id == expected
}

fn core_type(module: &str, name: &str, kind: DefinitionKind) -> DefinitionId {
    let module = ModuleIdentity::new("kagari-core", [module]).expect("fixed core type module path");
    DefinitionId::root(module)
        .and_then(|root| root.child(kind, name, 0))
        .expect("fixed core type declaration name")
}

/// The type constructed by async functions and blocks, regardless of imports.
pub fn future_declaration() -> DefinitionId {
    static NAME: LazyLock<DefinitionId> =
        LazyLock::new(|| core_type("future", "Future", DefinitionKind::NativeType));
    NAME.clone()
}

fn applied(declaration: DefinitionId, arguments: Vec<Ty>) -> Ty {
    Ty::enumeration(NominalTy {
        declaration,
        arguments,
        associated_types: Default::default(),
    })
}

pub fn option_declaration() -> DefinitionId {
    static NAME: LazyLock<DefinitionId> =
        LazyLock::new(|| core_type("option", "Option", DefinitionKind::Enum));
    NAME.clone()
}

pub fn result_declaration() -> DefinitionId {
    static NAME: LazyLock<DefinitionId> =
        LazyLock::new(|| core_type("result", "Result", DefinitionKind::Enum));
    NAME.clone()
}

pub fn ordering_declaration() -> DefinitionId {
    static NAME: LazyLock<DefinitionId> =
        LazyLock::new(|| core_type("cmp", "Ordering", DefinitionKind::Enum));
    NAME.clone()
}

pub fn bound_declaration() -> DefinitionId {
    static NAME: LazyLock<DefinitionId> =
        LazyLock::new(|| core_type("ops", "Bound", DefinitionKind::Enum));
    NAME.clone()
}

/// Construct the nominal type required by `Iterator.next`.
pub fn option(item: Ty) -> Ty {
    applied(option_declaration(), vec![item])
}

/// Construct the nominal result type for checked conversions.
pub fn result(value: Ty, error: Ty) -> Ty {
    applied(result_declaration(), vec![value, error])
}

pub fn control_flow_declaration() -> DefinitionId {
    static NAME: LazyLock<DefinitionId> =
        LazyLock::new(|| core_type("ops", "ControlFlow", DefinitionKind::Enum));
    NAME.clone()
}

/// Core enum declarations with conditional member comparison and hashing.
/// User enum shapes never imply these protocols; explicit implementations win.
pub fn member_comparison(id: &DefinitionId) -> bool {
    id.module().package() == "kagari-core"
        && id.depth() == 1
        && id.kind() == Some(DefinitionKind::Enum)
        && id.occurrence() == Some(0)
        && id.name().is_some_and(|name| {
            [
                ("option", "Option"),
                ("result", "Result"),
                ("cmp", "Ordering"),
                ("ops", "Bound"),
                ("ops", "ControlFlow"),
            ]
            .into_iter()
            .any(|(module, expected)| name == expected && id.module().path_eq(&[module]))
        })
}
