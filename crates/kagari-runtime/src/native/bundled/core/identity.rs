//! Names of the Core declarations used by built-in adapters.
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};

pub(super) fn type_id(name: &str, kind: DefinitionKind) -> DefinitionId {
    let module = match name {
        "Option" => "option",
        "Result" => "result",
        "ParseError" | "TryFromIntError" => "num",
        "CharTryFromError" => "char",
        "SpawnError" => "task",
        _ => unreachable!("unknown built-in type {name}"),
    };

    let module = ModuleIdentity::new("kagari-core", [module]).expect("built-in module fits");
    DefinitionId::root(module)
        .and_then(|root| root.child(kind, name, 0))
        .expect("built-in declaration fits")
}
