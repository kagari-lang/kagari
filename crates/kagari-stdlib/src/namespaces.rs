//! Canonical declaration ownership and public package spelling of the bundled library.
use kagari_common::identity::{ModuleIdentity, ModuleIdentityError, table::DefinitionTable};
use kagari_types::{scalar::BuiltinType, ty::Ty};

/// Resolves a public package spelling and a `::`-separated path.
/// Returns an error if the path exceeds the identity representation limit.
pub fn module(package: &str, path: &str) -> Result<ModuleIdentity, ModuleIdentityError> {
    let package = match package {
        "core" => "kagari-core",
        "alloc" => "kagari-alloc",
        "std" => "kagari-std",
        other => other,
    };
    ModuleIdentity::new(package, path.split("::"))
}

pub fn source_module(identity: &ModuleIdentity) -> String {
    let package = match identity.package().as_str() {
        "kagari-core" => "core",
        "kagari-alloc" => "alloc",
        "kagari-std" => "std",
        other => other,
    };
    let mut name = format!("{package}::");
    for (index, segment) in identity.segments().enumerate() {
        if index != 0 {
            name.push_str("::");
        }
        name.push_str(segment);
    }
    name
}

pub fn trait_owner(name: &str) -> ModuleIdentity {
    match name {
        "Iterator" | "Iterable" | "FromIterator" | "Sum" | "Product" => module("core", "iter"),
        "PartialEq" | "Eq" | "PartialOrd" | "Ord" => module("core", "cmp"),
        "Hash" => module("core", "hash"),
        "Debug" | "Display" => module("core", "fmt"),
        "From" | "Into" | "TryFrom" | "TryInto" => module("core", "convert"),
        "FromStr" => module("core", "str"),
        "Default" => module("core", "default"),
        "Add" | "Sub" | "Mul" | "Div" | "Rem" | "BitAnd" | "BitOr" | "BitXor" | "Shl" | "Shr"
        | "Neg" | "Not" | "Index" | "Fn" | "RangeBounds" | "Try" | "FromResidual" => {
            module("core", "ops")
        }
        "List" | "MutableList" | "Map" | "MutableMap" | "Set" | "MutableSet" => {
            module("std", "collections")
        }
        _ => panic!("unknown bundled trait {name}"),
    }
    .expect("bundled trait module path fits")
}

pub fn type_owner(name: &str) -> ModuleIdentity {
    match name {
        "String" => module("alloc", "string"),
        "Vec" => module("alloc", "vec"),
        "Option" => module("core", "option"),
        "Result" => module("core", "result"),
        "Future" => module("core", "future"),

        "Task" | "TaskScope" | "SpawnError" => module("core", "task"),
        "Ordering" => module("core", "cmp"),
        "ParseError" | "TryFromIntError" => module("core", "num"),
        "CharTryFromError" => module("core", "char"),
        "ControlFlow" | "Bound" | "Range" | "RangeInclusive" | "RangeFrom" | "RangeTo"
        | "RangeToInclusive" | "RangeFull" => module("core", "ops"),
        "CollectionCursor" | "MapIterator" | "FilterIterator" | "TakeIterator"
        | "FilterMapIterator" | "SkipIterator" | "EnumerateIterator" | "ZipIterator"
        | "ChainIterator" => module("core", "iter"),
        "HashMap" | "HashSet" => module("std", "collections"),
        _ => panic!("unknown bundled type {name}"),
    }
    .expect("bundled type module path fits")
}

pub fn receiver_owner(ty: &Ty, definitions: &DefinitionTable) -> Option<ModuleIdentity> {
    let path = match ty {
        Ty::NativeObject(nominal)
        | Ty::Struct(nominal)
        | Ty::Enum(nominal)
        | Ty::Trait(nominal) => {
            return Some(
                definitions
                    .resolve(nominal.declaration)
                    .ok()?
                    .module()
                    .clone(),
            );
        }
        Ty::Builtin(BuiltinType::String) => return Some(type_owner("String")),
        Ty::Builtin(BuiltinType::Char) => "char",
        Ty::Builtin(_) => "num",
        Ty::Array(..) => "array",

        Ty::Range(..) => "ops",
        _ => return None,
    };
    Some(module("core", path).expect("bundled receiver module path fits"))
}

pub fn is_language_module(identity: &ModuleIdentity) -> bool {
    identity.package().as_str() == "kagari-core"
        && identity.path_len() == 1
        && matches!(
            identity.segment(0),
            Some("iter" | "cmp" | "hash" | "fmt" | "convert" | "ops")
        )
}
