//! Closed Native providers and the exact language-owned exceptions.

use crate::{
    declarations::{FnDecl, callable::CallableImplementation},
    native_import::foundation::FoundationNative,
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_types::{
    language::{Protocol, binding, constructors::language_type},
    scalar::BuiltinType,
    ty::{GenericParam, NominalTy, Ty, TyKind, validation::Parameters},
};
use serde::{Deserialize, Serialize};

/// Canonical public Native method for one readonly field of its receiver.
/// Admission must also verify the receiver, access and exact result type.
pub fn snapshot_getter(field: &str) -> String {
    format!("get_{field}")
}

/// Portable storage capabilities contain parameter positions, never Rust types,
/// function pointers or container names interpreted by the compiler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NativeStorageLayout {
    Opaque,

    /// One invariant completed-output parameter; only the runtime supplies storage.
    Future,
    /// Cached shared output, independent of the retired execution frames.
    Task,
    /// Runtime-local admission authority; only the host creates scopes.
    TaskScope,
}

impl NativeStorageLayout {
    /// Derive the expected layout of a non-constructor native type from its exact
    /// declaration ID, independently of the layout supplied by a registration.
    pub fn from_definition(id: &DefinitionId) -> Self {
        if language_type(id, "kagari-core", "future", "Future") {
            Self::Future
        } else if language_type(id, "kagari-core", "task", "Task") {
            Self::Task
        } else if language_type(id, "kagari-core", "task", "TaskScope") {
            Self::TaskScope
        } else {
            Self::Opaque
        }
    }

    pub(super) fn accepts_arity(self, arity: usize) -> bool {
        match self {
            Self::Opaque => arity <= 1,
            Self::Future | Self::Task => arity == 1,
            Self::TaskScope => arity == 0,
        }
    }

    /// Opaque is a representation, not permission to supply a storage template.
    pub fn valid_for(self, id: &DefinitionId, arity: usize) -> bool {
        self == Self::from_definition(id)
            && self.accepts_arity(arity)
            && (self != Self::Opaque || arity == usize::from(is_buffer_declaration(id)))
    }
}

/// The fixed-capacity language buffer uses the ordinary opaque ABI tag.
pub fn is_buffer_declaration(id: &DefinitionId) -> bool {
    language_type(id, "kagari-alloc", "buffer", "Buffer")
}

/// Recognize a reserved callable slot, not proof of its signature or installation.
/// Providers must also pass `validate_native_declarations` before use.
pub fn is_foundation_provider(id: &DefinitionId) -> bool {
    Provider::for_id(id).is_some()
}

#[derive(Clone, Copy)]
enum Provider {
    Range(FoundationNative),
    Join,
    TryJoin,
    Spawn,
    Cancel,
    FromFn,
    Length,
    Index,
    Fill,
    Copy,
    CopyFrom,
    CopyWithin,
    Buffer(BufferMethod),
}

/// Sealed typed storage operations. Only the exact Alloc declaration can select one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferMethod {
    New,
    Capacity,
    Read,
    Write,
    Copy,
    Release,
    Swap,
    ShiftRight,
    ShiftLeft,
    ToArray,
}

impl Provider {
    fn for_id(id: &DefinitionId) -> Option<Self> {
        if let Some(range) = FoundationNative::for_id(id) {
            return Some(Self::Range(range));
        }
        let module = id.module();
        if module.path_len() != 1 || id.occurrence() != Some(0) {
            return None;
        }
        let owner = (module.package().as_str(), module.segment(0)?);
        if id.depth() == 1 && id.kind() == Some(DefinitionKind::Function) {
            return match (owner, id.name()?) {
                (("kagari-core", "array"), "from_fn") => Some(Self::FromFn),
                (("kagari-core", "task"), "join") => Some(Self::Join),
                (("kagari-core", "task"), "try_join") => Some(Self::TryJoin),
                _ => None,
            };
        }
        let parent = id.parent()?;
        if id.depth() != 2
            || id.kind() != Some(DefinitionKind::Method)
            || parent.kind() != Some(DefinitionKind::Impl)
            || parent.name() != Some("")
        {
            return None;
        }
        Some(match (owner, parent.occurrence()?, id.name()?) {
            (("kagari-core", "task"), 0, "spawn") => Self::Spawn,
            (("kagari-core", "task"), 1, "cancel") => Self::Cancel,
            (("kagari-core", "array"), 0, "len") => Self::Length,
            (("kagari-core", "array"), 0, "fill") => Self::Fill,
            (("kagari-core", "array"), 0, "copy") => Self::Copy,
            (("kagari-core", "array"), 0, "copy_from") => Self::CopyFrom,
            (("kagari-core", "array"), 0, "copy_within") => Self::CopyWithin,
            (("kagari-core", "array"), 1, "index") => Self::Index,
            (("kagari-alloc", "buffer"), 0, method) => Self::Buffer(match method {
                "new" => BufferMethod::New,
                "capacity" => BufferMethod::Capacity,
                "read" => BufferMethod::Read,
                "to_array" => BufferMethod::ToArray,
                "write" => BufferMethod::Write,
                "copy" => BufferMethod::Copy,
                "release" => BufferMethod::Release,
                "swap" => BufferMethod::Swap,
                "shift_right" => BufferMethod::ShiftRight,
                "shift_left" => BufferMethod::ShiftLeft,
                _ => return None,
            }),
            _ => return None,
        })
    }

    fn matches(self, id: &DefinitionId, function: &FnDecl, outer: &Parameters) -> bool {
        if let Self::Range(range) = self {
            return outer.is_empty() && range.function_matches(id, function);
        }
        let signature = &function.signature;
        if function.host_policy.is_some()
            || function.method_policy != Default::default()
            || !signature.bounds.is_empty()
            || function.implementation != CallableImplementation::Native(id.clone())
        {
            return false;
        }
        let (owner, arity) = match self {
            Self::Join => (id, 2),
            Self::TryJoin => (id, 3),
            Self::Spawn | Self::FromFn => (id, 1),
            _ => (id.parent().expect("foundation method"), 1),
        };
        // Public method tables split the impl binder out of the standalone signature.
        if outer.is_empty() {
            if signature
                .generic_params
                .iter()
                .map(|p| (p.owner.authored(), p.position))
                .ne((0..arity).map(|position| (Some(owner), position)))
            {
                return false;
            }
        } else if owner == id
            || !signature.generic_params.is_empty()
            || outer.len() != 1
            || !outer.contains(&(owner.clone(), 0))
        {
            return false;
        }
        let parameter = |position| {
            GenericParam {
                owner: owner.into(),
                position,
            }
            .as_type()
        };
        let t = parameter(0);
        let uint = Ty::builtin(BuiltinType::U64);
        let unit = Ty::builtin(BuiltinType::Unit);
        let root = DefinitionId::root(id.module().clone()).expect("foundation module");
        let nominal = |kind, name: &str, arguments| NominalTy {
            declaration: root.child(kind, name, 0).expect("foundation type"),
            arguments,
            associated_types: Default::default(),
        };
        let storage = |name, arguments| {
            Ty::native_object(nominal(DefinitionKind::NativeType, name, arguments))
        };
        let future = |output| {
            Ty::native_object(NominalTy {
                declaration: binding::future_declaration(),
                arguments: vec![output],
                associated_types: Default::default(),
            })
        };
        let (params, result) = match self {
            Self::Range(_) => unreachable!(),
            Self::Join | Self::TryJoin => {
                let wrap = |ty| {
                    if matches!(self, Self::TryJoin) {
                        binding::result(ty, parameter(2))
                    } else {
                        ty
                    }
                };
                let b = parameter(1);
                (
                    vec![
                        ("left", future(wrap(t.clone()))),
                        ("right", future(wrap(b.clone()))),
                    ],
                    future(wrap(Ty::tuple(vec![t, b]))),
                )
            }
            Self::Spawn => (
                vec![
                    ("self", storage("TaskScope", vec![])),
                    ("future", future(t.clone())),
                ],
                binding::result(
                    storage("Task", vec![t]),
                    Ty::enumeration(nominal(DefinitionKind::Enum, "SpawnError", vec![])),
                ),
            ),
            Self::Cancel => (vec![("self", storage("Task", vec![t]))], unit),
            Self::FromFn => {
                let make = Ty::new(TyKind::Function {
                    params: vec![uint.clone()],
                    result: Box::new(t.clone()),
                });
                (
                    vec![("count", uint), ("make", make)],
                    Ty::array(Box::new(t)),
                )
            }
            Self::Fill => (
                vec![("self", Ty::array(Box::new(t.clone()))), ("value", t)],
                unit,
            ),
            Self::Copy => {
                let array = Ty::array(Box::new(t));
                (vec![("self", array.clone())], array)
            }
            Self::CopyFrom => {
                let array = Ty::array(Box::new(t));
                (vec![("self", array.clone()), ("source", array)], unit)
            }
            Self::CopyWithin => (
                vec![
                    ("self", Ty::array(Box::new(t))),
                    ("source", uint.clone()),
                    ("target", uint.clone()),
                    ("count", uint),
                ],
                unit,
            ),
            Self::Length => (vec![("self", Ty::array(Box::new(t)))], uint),
            Self::Index => (
                vec![("self", Ty::array(Box::new(t.clone()))), ("key", uint)],
                t,
            ),
            Self::Buffer(method) => method.signature(storage("Buffer", vec![t.clone()]), t),
        };
        signature.return_type == result
            && signature
                .params
                .iter()
                .map(|p| (p.name.as_str(), &p.ty, p.mutable))
                .eq(params.iter().map(|(name, ty)| (*name, ty, false)))
    }
}

impl BufferMethod {
    /// Identify an operation after declaration verification, never by spelling alone.
    pub fn for_id(id: &DefinitionId) -> Option<Self> {
        match Provider::for_id(id)? {
            Provider::Buffer(operation) => Some(operation),
            _ => None,
        }
    }

    fn signature(self, buffer: Ty, item: Ty) -> (Vec<(&'static str, Ty)>, Ty) {
        let uint = Ty::builtin(BuiltinType::U64);
        let unit = Ty::builtin(BuiltinType::Unit);
        let receiver = ("self", buffer.clone());
        let index = ("index", uint.clone());
        let start = ("start", uint.clone());
        let count = ("count", uint.clone());
        match self {
            Self::New => (vec![("capacity", uint)], buffer),
            Self::Capacity => (vec![receiver], uint),
            Self::Read => (vec![receiver, index], item),
            Self::ToArray => (vec![receiver, count], Ty::array(Box::new(item))),
            Self::Write => (vec![receiver, index, ("value", item)], unit),
            Self::Copy => (
                vec![
                    receiver,
                    ("source", uint.clone()),
                    ("dest", buffer),
                    ("target", uint),
                    count,
                ],
                unit,
            ),
            Self::Release | Self::ShiftLeft => (vec![receiver, start, count], unit),
            Self::Swap => (
                vec![receiver, ("left", uint.clone()), ("right", uint)],
                unit,
            ),
            Self::ShiftRight => (vec![receiver, start, count, ("value", item)], unit),
        }
    }
}

pub(super) fn provider_valid(id: &DefinitionId, function: &FnDecl, outer: &Parameters) -> bool {
    let CallableImplementation::Native(binding) = &function.implementation else {
        return false;
    };
    if let Some(provider) = Provider::for_id(id) {
        return provider.matches(id, function, outer);
    }
    // Both callers check every nested type with type_valid. With no binders
    // and no Self owner that also excludes unresolved projections.
    !is_foundation_provider(binding)
        && id.parent().and_then(DefinitionId::kind) != Some(DefinitionKind::Trait)
        && binding.parent().and_then(DefinitionId::kind) != Some(DefinitionKind::Trait)
        && outer.is_empty()
        && function.signature.generic_params.is_empty()
}

/// Check the independently carried impl, including static methods with no `self`.
/// The signature validator separately authenticates the binding and its types.
pub(crate) fn method_context_valid(
    function: &FnDecl,
    receiver: &Ty,
    interface: Option<&Ty>,
    parameters: &[GenericParam],
    has_bounds: bool,
) -> bool {
    let CallableImplementation::Native(binding) = &function.implementation else {
        return true;
    };
    let Some(provider) = Provider::for_id(binding) else {
        return parameters.is_empty();
    };
    if has_bounds || parameters.len() != usize::from(!matches!(provider, Provider::Spawn)) {
        return false;
    }
    let signature = &function.signature;
    let expected = match provider {
        Provider::Buffer(BufferMethod::New) => &signature.return_type,
        Provider::Buffer(_)
        | Provider::Spawn
        | Provider::Cancel
        | Provider::Fill
        | Provider::Copy
        | Provider::CopyFrom
        | Provider::CopyWithin
        | Provider::Length
        | Provider::Index => {
            let Some(first) = signature.params.first() else {
                return false;
            };
            &first.ty
        }
        _ => return false,
    };
    if receiver != expected {
        return false;
    }
    if matches!(provider, Provider::Index) {
        let Some(TyKind::Trait(index)) = interface.map(Ty::kind) else {
            return false;
        };
        let id = Protocol::Index.definition();
        index.declaration == id
            && index.arguments == [Ty::builtin(BuiltinType::U64)]
            && index.associated_types.iter().all(|(member, ty)| {
                member.parent() == Some(&id)
                    && member.name() == Some("Output")
                    && member.occurrence() == Some(0)
                    && ty == &signature.return_type
            })
    } else {
        interface.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::NativeStorageLayout;
    use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_types::language::binding;

    #[test]
    fn specialized_storage_is_reserved_to_exact_definitions() {
        let task =
            |package| DefinitionId::root(ModuleIdentity::new(package, ["task"]).unwrap()).unwrap();
        let root = task("kagari-core");
        let native = DefinitionKind::NativeType;
        assert_eq!(
            NativeStorageLayout::from_definition(&binding::future_declaration()),
            NativeStorageLayout::Future
        );
        for (name, layout) in [
            ("Task", NativeStorageLayout::Task),
            ("TaskScope", NativeStorageLayout::TaskScope),
        ] {
            assert_eq!(
                NativeStorageLayout::from_definition(&root.child(native, name, 0).unwrap()),
                layout
            );
        }
        for id in [
            task("kagari-std").child(native, "Task", 0).unwrap(),
            root.child(native, "Task", 1).unwrap(),
            root.child(DefinitionKind::Struct, "Task", 0).unwrap(),
            root.child(DefinitionKind::Struct, "Outer", 0)
                .unwrap()
                .child(native, "Task", 0)
                .unwrap(),
        ] {
            assert_eq!(
                NativeStorageLayout::from_definition(&id),
                NativeStorageLayout::Opaque
            );
        }
    }
}
