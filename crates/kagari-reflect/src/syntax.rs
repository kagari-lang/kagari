//! Written type expressions and generic constraints in a declaration.
//!
//! Walk one level at a time. A reference keeps its own module, binder scope
//! and source position, even if several declarations use identical spellings.

use crate::Module;
use kagari_hir::hir::{
    ids::{GenericParamId, TypeRefId},
    item::behavior::{TraitBound, TraitRef},
    path::PathNames,
    ty::{TypeArgument, TypeArguments, TypeKind, TypeList},
};
use kagari_source::identity::FileSpan;
use std::fmt;

/// Type syntax before name resolution or substitution.
#[derive(Clone, Copy, Debug)]
pub struct WrittenType<'a> {
    pub(crate) module: Module<'a>,
    pub(crate) id: TypeRefId,
}

/// Immediate children of a type. For example, `[Point]` has a single
/// element type, while `Map<K, V>` has two positional arguments.
#[derive(Clone, Copy, Debug)]
pub enum Shape<'a> {
    Named(PathNames<'a>),
    Generic {
        path: PathNames<'a>,
        arguments: Arguments<'a>,
        callable_syntax: bool,
    },
    Projection {
        receiver: WrittenType<'a>,
        trait_ref: WrittenType<'a>,
        member: &'a str,
        arguments: Arguments<'a>,
    },
    Tuple(Types<'a>),
    Array(WrittenType<'a>),
    Function {
        parameters: Types<'a>,
        result: WrittenType<'a>,
    },
}

/// Tuple elements or function parameter types.
#[derive(Clone, Copy, Debug)]
pub struct Types<'a> {
    module: Module<'a>,
    list: TypeList<'a>,
}

impl<'a> Types<'a> {
    pub fn iter(self) -> impl ExactSizeIterator<Item = WrittenType<'a>> + 'a {
        self.list.iter().map(move |id| self.module.ty(id))
    }
}

/// Generic application arguments, including associated type bindings.
#[derive(Clone, Copy, Debug)]
pub struct Arguments<'a> {
    module: Module<'a>,
    args: TypeArguments<'a>,
}

impl<'a> Arguments<'a> {
    /// `T` has no label. `Item = T` has the label `Item`.
    pub fn iter(self) -> impl ExactSizeIterator<Item = (Option<&'a str>, WrittenType<'a>)> + 'a {
        self.args.entries().map(move |arg| match arg {
            TypeArgument::Positional(id) => (None, self.module.ty(id)),
            TypeArgument::Binding(label, id) => (Some(label), self.module.ty(id)),
        })
    }
}

impl<'a> Module<'a> {
    pub(crate) fn ty(self, id: TypeRefId) -> WrittenType<'a> {
        WrittenType { module: self, id }
    }

    pub(crate) fn traits(
        self,
        refs: &'a [TraitRef],
    ) -> impl ExactSizeIterator<Item = WrittenType<'a>> + 'a {
        refs.iter().map(move |t| self.ty(t.ty))
    }
}

impl fmt::Display for WrittenType<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

impl<'a> WrittenType<'a> {
    pub fn module(self) -> Module<'a> {
        self.module
    }

    /// The authored token range. A synthetic type uses its lowering site.
    pub fn span(self) -> FileSpan {
        self.module
            .location(self.module.hir().type_ref_span(self.id))
    }

    /// Source text including internal whitespace and comments. HIR strips
    /// redundant outer grouping. The implicit unit result of `fn(T)` or
    /// `Fn(T)` has an empty range immediately after the argument list.
    pub fn text(self) -> &'a str {
        let span = self.module.hir().type_ref_span(self.id);
        &self.module.source().text()[span.start..span.end]
    }

    pub fn shape(self) -> Shape<'a> {
        let module = self.module;
        match module.hir().type_ref(self.id).kind {
            TypeKind::Named(path) => Shape::Named(path),
            TypeKind::Generic {
                path,
                arguments,
                callable_syntax,
            } => Shape::Generic {
                path,
                arguments: Arguments {
                    module,
                    args: arguments,
                },
                callable_syntax,
            },
            TypeKind::Projection {
                receiver,
                trait_ref,
                member,
                arguments,
            } => Shape::Projection {
                receiver: module.ty(receiver),
                trait_ref: module.ty(trait_ref),
                member,
                arguments: Arguments {
                    module,
                    args: arguments,
                },
            },
            TypeKind::Tuple(list) => Shape::Tuple(Types { module, list }),
            TypeKind::Array(element) => Shape::Array(module.ty(element)),
            TypeKind::Function { params, result } => Shape::Function {
                parameters: Types {
                    module,
                    list: params,
                },
                result: module.ty(result),
            },
        }
    }
}

/// Parameters and predicates introduced here. For a method, visit its
/// owner separately for the enclosing trait or implementation scope.
#[derive(Debug, Clone, Copy)]
pub struct Generics<'a> {
    pub(crate) module: Module<'a>,
    pub(crate) parameters: &'a [GenericParamId],
    pub(crate) predicates: &'a [TraitBound],
}

impl<'a> Generics<'a> {
    pub fn parameters(self) -> impl ExactSizeIterator<Item = Parameter<'a>> + 'a {
        self.parameters.iter().map(move |&id| Parameter {
            module: self.module,
            id,
        })
    }

    pub fn predicates(self) -> impl ExactSizeIterator<Item = Predicate<'a>> + 'a {
        self.predicates.iter().map(move |bound| Predicate {
            module: self.module,
            bound,
        })
    }
}

/// A binder such as `T: Hash` in `struct Table<T: Hash>`.
#[derive(Debug, Clone, Copy)]
pub struct Parameter<'a> {
    pub(crate) module: Module<'a>,
    pub(crate) id: GenericParamId,
}

impl<'a> Parameter<'a> {
    pub fn name(self) -> &'a str {
        &self.module.view.items().generic_parameter(self.id).name
    }

    pub fn span(self) -> FileSpan {
        self.module
            .location(self.module.hir().generic_parameter_site(self.id).full)
    }

    pub fn bounds(self) -> impl ExactSizeIterator<Item = WrittenType<'a>> + 'a {
        self.module
            .traits(&self.module.view.items().generic_parameter(self.id).bounds)
    }
}

/// A single `where` constraint. The subject can be an associated type.
#[derive(Debug, Clone, Copy)]
pub struct Predicate<'a> {
    module: Module<'a>,
    bound: &'a TraitBound,
}

impl<'a> Predicate<'a> {
    pub fn subject(self) -> WrittenType<'a> {
        self.module.ty(self.bound.target_ref)
    }

    pub fn bounds(self) -> impl ExactSizeIterator<Item = WrittenType<'a>> + 'a {
        self.module.traits(&self.bound.traits)
    }
}
