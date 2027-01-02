//! Canonical declaration ownership and public package spelling of the bundled library.
use kagari_base::identity::{ModuleIdentity, ModuleIdentityError};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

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
        "Iterator" | "IteratorExt" | "Iterable" | "FromIterator" | "Sum" | "Product" => {
            module("core", "iter")
        }
        "PartialEq" | "Eq" | "PartialOrd" | "Ord" => module("core", "cmp"),
        "Hash" => module("core", "hash"),
        "Debug" | "Display" => module("core", "fmt"),
        "From" | "Into" | "TryFrom" | "TryInto" => module("core", "convert"),
        "FromStr" => module("core", "str"),
        "Default" => module("core", "default"),
        "Add" | "Sub" | "Mul" | "Div" | "Rem" | "BitAnd" | "BitOr" | "BitXor" | "Shl" | "Shr"
        | "Neg" | "Not" | "Index" | "IndexSet" | "Fn" | "RangeBounds" | "Try" | "FromResidual"
        | "CollectionLiteral" | "FromElements" | "FromEntries" | "FromRepeat" => {
            module("core", "ops")
        }
        "FloatMath" => module("std", "math"),
        "List" | "MutableList" | "Map" | "MutableMap" | "Set" | "MutableSet" => {
            module("std", "collections")
        }
        _ => panic!("unknown bundled trait {name}"),
    }
    .expect("bundled trait module path fits")
}

pub fn type_owner(name: &str) -> ModuleIdentity {
    match name {
        "String" | "Chars" | "CharIndices" | "Bytes" | "Lines" | "Split" | "SplitWhitespace" => {
            module("alloc", "string")
        }
        "ArrayCursor" => module("core", "array"),

        "Option" => module("core", "option"),
        "Result" => module("core", "result"),
        "Future" => module("core", "future"),

        "Task" | "TaskScope" | "SpawnError" => module("core", "task"),
        "Ordering" => module("core", "cmp"),
        "ParseError" | "TryFromIntError" => module("core", "num"),
        "CharTryFromError" => module("core", "char"),
        "ControlFlow" | "Bound" | "Range" | "RangeInclusive" | "RangeFrom" | "RangeTo"
        | "RangeToInclusive" | "RangeFull" | "RangeCursor" => module("core", "ops"),
        "MapIterator" | "FilterIterator" | "TakeIterator" | "FilterMapIterator"
        | "SkipIterator" | "EnumerateIterator" | "ZipIterator" | "ChainIterator" => {
            module("core", "iter")
        }
        "Sha256" => module("std", "digest"),
        "Duration" | "TimeError" => module("std", "time"),
        "Buffer" | "BoundsError" => module("std", "bytes"),
        "Reader" | "Writer" | "Endian" | "BinaryError" => module("std", "binary"),
        "DecodeError" => module("std", "hex"),
        "Alphabet" | "Padding" => module("std", "base64"),
        "BinaryHeap" | "BinaryHeapIter" => module("std", "collections::heap"),
        "BitSet" | "BitSetIter" => module("std", "collections::bit_set"),
        "BTreeMap" | "BTreeMapIter" => module("std", "collections::btree::map"),
        "BTreeSet" | "BTreeSetIter" => module("std", "collections::btree::set"),
        "Vec" | "VecIter" => module("std", "collections::sequence::vec"),
        "VecDeque" | "DequeIter" => module("std", "collections::sequence::deque"),
        "HashMap" | "HashMapIter" => module("std", "collections::hash::map"),
        "HashSet" | "HashSetIter" => module("std", "collections::hash::set"),
        "IndexMap" | "IndexMapIter" => module("std", "collections::hash::ordered::map"),
        "OrderedSet" | "OrderedSetIter" => module("std", "collections::hash::ordered::set"),
        _ => panic!("unknown bundled type {name}"),
    }
    .expect("bundled type module path fits")
}

pub fn receiver_owner(ty: &Ty) -> Option<ModuleIdentity> {
    let path = match ty.kind() {
        TyKind::NativeObject(nominal)
        | TyKind::Struct(nominal)
        | TyKind::ValueStruct(nominal)
        | TyKind::Enum(nominal)
        | TyKind::Trait(nominal) => {
            return Some(nominal.declaration.module().clone());
        }
        TyKind::Builtin(BuiltinType::String) => return Some(type_owner("String")),
        TyKind::Builtin(BuiltinType::Char) => "char",
        TyKind::Builtin(_) => "num",
        TyKind::Array(..) => "array",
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
