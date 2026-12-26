//! Exhaustive typed-syntax lowering; source maps retain whole-node origins.

use kagari_base::span::Span;
use kagari_syntax::ast::{
    borrow::Ast,
    misc::{GenericArgList, Path as AstPath, TuplePayload},
    site::Required,
    ty::{QualifiedType, TypeSyntax},
    views::{GenericArgumentView, TypeView},
};
use smallvec::SmallVec;

use crate::{
    hir::{
        ids::TypeRefId,
        path::Path,
        ty::{LoweredType, LoweredTypeArgument, LoweredTypeArguments},
    },
    lower::context::{Lowerer, syntax_span, token_span},
};

pub(super) fn lower_path(path: Option<Ast<'_, AstPath>>) -> Path<'_> {
    path.into_iter().flat_map(path_names).collect()
}

/// A recovered `E::` still has a qualifier. The empty terminal cannot
/// name a declaration, and keeps the path from becoming a local binding.
pub(super) fn path_names(path: Ast<'_, AstPath>) -> impl Iterator<Item = &str> {
    path.segments()
        .map(|name| name.source_text())
        .chain(path.terminal().is_none().then_some(""))
}

impl Lowerer {
    pub(crate) fn lower_payload_types(
        &mut self,
        payload: &Ast<'_, TuplePayload>,
    ) -> Vec<TypeRefId> {
        payload
            .type_entries()
            .map(|entry| self.lower_required_type(entry))
            .collect()
    }

    fn lower_required_type(&mut self, entry: Required<Ast<'_, TypeSyntax>>) -> TypeRefId {
        match entry {
            Required::Present(ty) => self.lower_type(&ty),
            Required::Missing { at } => self.alloc_type(
                Span::new(at as usize, at as usize),
                LoweredType::named("<missing>"),
            ),
        }
    }

    pub(crate) fn lower_type(&mut self, ty: &Ast<'_, TypeSyntax>) -> TypeRefId {
        let kind = match ty.view() {
            TypeView::Grouped(grouped) => {
                return grouped
                    .ty()
                    .map(|inner| self.lower_type(&inner))
                    .unwrap_or_else(|| {
                        self.alloc_type(syntax_span(ty), LoweredType::named("<missing>"))
                    });
            }
            TypeView::Named(path) => LoweredType::Named(lower_path(Some(path))),
            TypeView::Applied(applied) => {
                self.applied_type_kind(applied.path(), applied.arguments())
            }
            TypeView::Never(_) => LoweredType::named("!"),
            TypeView::Tuple(tuple) => LoweredType::Tuple(
                tuple
                    .element_types()
                    .map(|ty| self.lower_type(&ty))
                    .collect::<SmallVec<[_; 4]>>(),
            ),
            TypeView::Array(array) => LoweredType::Array(
                array
                    .element_type()
                    .map(|ty| self.lower_type(&ty))
                    .unwrap_or_else(|| self.synthetic_named_type("<missing>")),
            ),
            TypeView::Function(function) => LoweredType::Function {
                params: function.params().map(|ty| self.lower_type(&ty)).collect(),
                result: self.lower_callable_result(function.result(), token_span(ty).end),
            },
            TypeView::Qualified(qualified) => self.projection_kind(&qualified),
            TypeView::Error(_) => LoweredType::named("<missing>"),
        };
        self.alloc_type(syntax_span(ty), kind)
    }

    /// Both `fn(T)` and `Fn(T)` default to unit at the end of the input list.
    /// The parser owns diagnostics for a written arrow with a missing type.
    pub(super) fn lower_callable_result(
        &mut self,
        result: Option<Required<Ast<'_, TypeSyntax>>>,
        end: usize,
    ) -> TypeRefId {
        match result {
            Some(entry) => self.lower_required_type(entry),
            None => self.alloc_type(Span::new(end, end), LoweredType::Tuple(Default::default())),
        }
    }

    pub(crate) fn lower_qualified_type(&mut self, qualified: &Ast<'_, QualifiedType>) -> TypeRefId {
        let kind = self.projection_kind(qualified);
        self.alloc_type(syntax_span(qualified), kind)
    }

    fn projection_kind<'a>(&mut self, qualified: &Ast<'a, QualifiedType>) -> LoweredType<'a> {
        LoweredType::Projection {
            arguments: qualified
                .generic_args()
                .map(|arguments| self.lower_type_arguments(arguments))
                .unwrap_or_default(),
            receiver: qualified
                .receiver()
                .map(|ty| self.lower_type(&ty))
                .unwrap_or_else(|| self.synthetic_named_type("<missing>")),
            trait_ref: qualified
                .trait_ref()
                .map(|reference| self.lower_trait_ref(&reference).ty)
                .unwrap_or_else(|| self.synthetic_named_type("<missing>")),
            member: qualified
                .member()
                .and_then(|name| name.text())
                .unwrap_or_default(),
        }
    }

    pub(super) fn applied_type_kind<'a>(
        &mut self,
        path: Option<Ast<'a, AstPath>>,
        list: Ast<'_, GenericArgList>,
    ) -> LoweredType<'a> {
        LoweredType::Generic {
            path: lower_path(path),
            arguments: self.lower_type_arguments(list),
            callable_syntax: false,
        }
    }

    fn lower_type_arguments(&mut self, list: Ast<'_, GenericArgList>) -> LoweredTypeArguments {
        list.arguments()
            .map(|argument| match argument {
                GenericArgumentView::Type(ty) => {
                    LoweredTypeArgument::Positional(self.lower_type(&ty))
                }
                GenericArgumentView::Binding(binding) => {
                    let name = binding.name_text().unwrap_or_default();
                    let ty = binding
                        .ty()
                        .map(|ty| self.lower_type(&ty))
                        .unwrap_or_else(|| self.synthetic_named_type("<missing>"));
                    LoweredTypeArgument::Binding(name, ty)
                }
            })
            .collect()
    }
}
