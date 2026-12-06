//! Unchecked source type references, distinct from semantic `crate::types` facts.

use std::borrow::Cow;

use smallvec::SmallVec;

use crate::hir::{
    ids::TypeRefId,
    path::{NameStorage, Path, PathNames, Symbol},
    stmt::LocalSlot,
};

/// Borrowed type syntax in a declaration or body, decoded without allocating.
/// Child IDs are qualified for the same lowering and owner. Use
/// [`HirNodes::type_ref_span`](crate::hir::nodes::HirNodes::type_ref_span) for the source range.
#[derive(Debug, Clone, Copy)]
pub struct TypeView<'a> {
    pub kind: TypeKind<'a>,
}

pub(super) type TypeSlot = LocalSlot<TypeRefId>;

pub(super) fn qualify_type(id: TypeRefId, slot: TypeSlot) -> TypeRefId {
    TypeRefId::new(id.arena(), id.owner(), slot.index())
}

/// A sequence of positional child types, such as tuple elements or function parameters.
#[derive(Debug, Clone, Copy)]
pub struct TypeList<'a> {
    parent: TypeRefId,
    slots: &'a [TypeSlot],
}

impl<'a> TypeList<'a> {
    pub(super) fn new(parent: TypeRefId, slots: &'a [TypeSlot]) -> Self {
        Self { parent, slots }
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = TypeRefId> + DoubleEndedIterator + 'a {
        self.slots
            .iter()
            .map(move |&slot| qualify_type(self.parent, slot))
    }

    pub fn len(self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(self) -> bool {
        self.slots.is_empty()
    }
}

/// One argument applied to a type or trait, in the order it was written.
#[derive(Debug, Clone, Copy)]
pub enum TypeArgument<'a> {
    Positional(TypeRefId),
    Binding(&'a str, TypeRefId),
}

impl TypeArgument<'_> {
    pub fn ty(self) -> TypeRefId {
        match self {
            Self::Positional(ty) | Self::Binding(_, ty) => ty,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct StoredTypeArgument {
    pub(super) ty: TypeSlot,
    pub(super) binding: Option<Symbol>,
}

const _: () = assert!(size_of::<TypeSlot>() == 4);
const _: () = assert!(size_of::<StoredTypeArgument>() == 8);

/// Ordered arguments of a type application, including recoverable bindings.
#[derive(Debug, Clone, Copy)]
pub struct TypeArguments<'a> {
    parent: TypeRefId,
    entries: &'a [StoredTypeArgument],
    names: &'a NameStorage,
}

impl<'a> TypeArguments<'a> {
    pub(super) fn new(
        parent: TypeRefId,
        entries: &'a [StoredTypeArgument],
        names: &'a NameStorage,
    ) -> Self {
        Self {
            parent,
            entries,
            names,
        }
    }

    pub fn entries(
        self,
    ) -> impl ExactSizeIterator<Item = TypeArgument<'a>> + DoubleEndedIterator + 'a {
        self.entries.iter().map(move |entry| {
            let ty = qualify_type(self.parent, entry.ty);
            match entry.binding {
                Some(name) => TypeArgument::Binding(self.names.resolve(name), ty),
                None => TypeArgument::Positional(ty),
            }
        })
    }

    pub fn is_empty(self) -> bool {
        self.entries.is_empty()
    }

    pub fn positional(self) -> impl Iterator<Item = TypeRefId> + 'a {
        self.entries
            .iter()
            .filter(|entry| entry.binding.is_none())
            .map(move |entry| qualify_type(self.parent, entry.ty))
    }

    pub fn bindings(self) -> impl Iterator<Item = (&'a str, TypeRefId)> + 'a {
        self.entries.iter().filter_map(move |entry| {
            let name = self.names.resolve(entry.binding?);
            Some((name, qualify_type(self.parent, entry.ty)))
        })
    }

    pub(crate) fn positional_after_binding(self) -> bool {
        self.entries
            .iter()
            .skip_while(|entry| entry.binding.is_none())
            .any(|entry| entry.binding.is_none())
    }
}

/// Source spelling with unchecked child types.
///
/// | Source fragment | View |
/// | --- | --- |
/// | `i32`, `m::Point`, `T::Item` | `Named` with the written path segments |
/// | `Reader<i32, Item = String>` | `Generic` with positional `i32`, then binding `Item = String` |
/// | `<T as Family>::Item<i32>` | `Projection` with receiver `T`, trait ref `Family`, member `Item` and argument `i32` |
/// | `(i32, String)` / `()` | `Tuple` with two / zero elements |
/// | `[i32]` | `Array` with element `i32`; no stored length |
/// | `fn(i32, String) -> bool` | `Function` with two parameters and result `bool` |
///
/// Callable bounds such as `Fn(i32, String) -> bool` use `Generic` with
/// `callable_syntax: true`, a tuple argument and an `Output` binding. Grouping
/// parentheses collapse, while `_` and recovery spellings such as `<missing>`
/// are represented as names. An explicit empty argument list is still `Generic`.
#[derive(Debug, Clone, Copy)]
pub enum TypeKind<'a> {
    Named(PathNames<'a>),
    Generic {
        path: PathNames<'a>,
        arguments: TypeArguments<'a>,
        callable_syntax: bool,
    },
    Projection {
        arguments: TypeArguments<'a>,
        receiver: TypeRefId,
        trait_ref: TypeRefId,
        member: &'a str,
    },
    Tuple(TypeList<'a>),
    Array(TypeRefId),
    Function {
        params: TypeList<'a>,
        result: TypeRefId,
    },
}

impl<'a> TypeKind<'a> {
    /// The written base path of a bare or applied type, not a projection.
    pub fn path(self) -> Option<PathNames<'a>> {
        match self {
            Self::Named(path) | Self::Generic { path, .. } => Some(path),
            _ => None,
        }
    }

    pub(crate) fn push_children(self, pending: &mut Vec<TypeRefId>) {
        match self {
            Self::Named(_) => {}
            Self::Generic { arguments, .. } => {
                pending.extend(arguments.entries().map(TypeArgument::ty));
            }
            Self::Projection {
                arguments,
                receiver,
                trait_ref,
                ..
            } => {
                pending.extend(arguments.entries().map(TypeArgument::ty));
                pending.extend([receiver, trait_ref]);
            }
            Self::Tuple(elements) => pending.extend(elements.iter()),
            Self::Array(element) => pending.push(element),
            Self::Function { params, result } => {
                pending.extend(params.iter());
                pending.push(result);
            }
        }
    }
}

/// Transient inputs consumed by allocation; these qualified IDs never enter the pools.
pub(crate) type TypeBuffer = SmallVec<[TypeRefId; 4]>;
pub(crate) type LoweredTypeArguments = SmallVec<[LoweredTypeArgument; 4]>;

#[derive(Debug)]
pub(crate) enum LoweredTypeArgument {
    Positional(TypeRefId),
    Binding(String, TypeRefId),
}

#[derive(Debug)]
pub(crate) enum LoweredType<'a> {
    Named(Path<'a>),
    Generic {
        path: Path<'a>,
        arguments: LoweredTypeArguments,
        callable_syntax: bool,
    },
    Projection {
        arguments: LoweredTypeArguments,
        receiver: TypeRefId,
        trait_ref: TypeRefId,
        member: String,
    },
    Tuple(TypeBuffer),
    Array(TypeRefId),
    Function {
        params: TypeBuffer,
        result: TypeRefId,
    },
}

impl<'a> LoweredType<'a> {
    pub(crate) fn named(name: impl Into<Cow<'a, str>>) -> Self {
        Self::Named(Path::single(name))
    }
}
