//! Names of the Core declarations used by built-in adapters.
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};

pub fn trait_id(name: &str) -> DefinitionId {
    let module = match name {
        "Iterator" | "Iterable" => "iter",
        "PartialEq" => "cmp",
        _ => unreachable!("unknown built-in trait {name}"),
    };
    declaration(module, DefinitionKind::Trait, name)
}

pub(super) fn type_id(name: &str, kind: DefinitionKind) -> DefinitionId {
    let module = match name {
        "Option" => "option",
        "Result" => "result",
        "ParseError" | "TryFromIntError" => "num",
        "CharTryFromError" => "char",
        "SpawnError" => "task",
        _ => unreachable!("unknown built-in type {name}"),
    };
    declaration(module, kind, name)
}

fn declaration(module: &str, kind: DefinitionKind, name: &str) -> DefinitionId {
    let module = ModuleIdentity::new("kagari-core", [module]).expect("built-in module fits");
    DefinitionId::root(module)
        .and_then(|root| root.child(kind, name, 0))
        .expect("built-in declaration fits")
}
