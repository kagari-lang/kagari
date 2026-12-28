//! Names, lists and signature access with retained source context.

use std::iter;

use kagari_base::span::Span;

use crate::{
    ast::{
        borrow::{Ast, NodeData},
        item::{Visibility, VisibilityKind},
        misc::{
            AssociatedTypeBinding, CallableTrait, Field, FieldList, GenericArgList,
            GenericArgument, GenericParam, GenericParamList, Name, NamedPayload, Param, ParamList,
            ParameterType, Path, PayloadField, TraitApplication, TraitBoundList, TraitRef,
            TuplePayload, Variant, VariantList, VariantPayload, WhereClause, WherePredicate,
            Writeability,
        },
        site::Required,
        tokens::Token,
        ty::TypeSyntax,
        views::{GenericArgumentView, TypeView},
    },
    token::TokenKind,
};

impl<'a, K> Ast<'a, Token<K>> {
    pub fn text(self) -> &'a str {
        self.source_text()
    }

    pub fn kind(self) -> TokenKind {
        self.owner.lexical.kind(self.node.index() as usize)
    }
}

impl Ast<'_, Name> {
    /// Copy this name's exact spelling. Use `source_text()` for a borrowed slice.
    pub fn text(self) -> Option<String> {
        Some(self.source_text().to_owned())
    }
}

impl<'a> Ast<'a, Path> {
    /// Present path names in authored order, skipping any missing segment names.
    pub fn segments(self) -> impl Iterator<Item = Ast<'a, Name>> {
        let (first, rest) = match self.node {
            Path::Single(name) => (name, &[][..]),
            Path::Segmented(path) => (&path.first, path.rest.as_slice()),
        };
        iter::once(self.with(first)).chain(
            rest.iter()
                .filter_map(move |segment| segment.name.as_ref().map(|name| self.with(name))),
        )
    }

    /// The terminal name, or `None` after a trailing `::` even when a qualifier is present.
    pub fn terminal(self) -> Option<Ast<'a, Name>> {
        let name = match self.node {
            Path::Single(name) => name,
            Path::Segmented(path) => match path.rest.last() {
                Some(segment) => segment.name.as_ref()?,
                None => &path.first,
            },
        };
        Some(self.with(name))
    }

    /// Join present segment names with `::`, allocating normalized path text.
    /// This omits source trivia and missing segments; `source_text()` preserves
    /// exact spelling and `data()` retains malformed segment roles.
    pub fn text(self) -> Option<String> {
        Some(
            self.segments()
                .filter_map(|name| name.text())
                .collect::<Vec<_>>()
                .join("::"),
        )
    }
}

impl<'a> Ast<'a, GenericParamList> {
    pub fn params(self) -> impl Iterator<Item = Ast<'a, GenericParam>> {
        self.list(&self.node.parameters)
    }
}

impl<'a> Ast<'a, GenericParam> {
    required_child!(name, Name, name);

    pub fn name_text(self) -> Option<String> {
        self.name()?.text()
    }

    pub fn bounds(self) -> Option<Ast<'a, TraitBoundList>> {
        self.node
            .bounds
            .as_ref()?
            .bounds
            .as_ref()
            .map(|bounds| self.with(bounds))
    }
}

impl<'a> Ast<'a, GenericArgList> {
    /// Returns the angle interior and written slot, including either insertion edge.
    /// In `<, T U>` the slots at `T` and `U` are 1 and 2. A missing comma or
    /// closing `>` takes effect at its recovery anchor. Bindings count as entries.
    pub fn argument_slot(self, offset: usize) -> Option<(Span, usize)> {
        self.with(&self.node.arguments)
            .argument_slot(&self.node.open, &self.node.close, offset)
    }

    /// Present arguments in authored order, skipping missing list entries.
    pub fn arguments(self) -> impl Iterator<Item = GenericArgumentView<'a>> {
        self.list(&self.node.arguments)
            .map(|argument| match argument.node {
                GenericArgument::Type(ty) => GenericArgumentView::Type(argument.with(ty)),
                GenericArgument::Binding(binding) => {
                    GenericArgumentView::Binding(argument.with(binding))
                }
            })
    }

    pub fn args(self) -> impl Iterator<Item = Ast<'a, TypeSyntax>> {
        self.arguments().filter_map(|argument| match argument {
            GenericArgumentView::Type(ty) => Some(ty),
            GenericArgumentView::Binding(_) => None,
        })
    }

    pub fn bindings(self) -> impl Iterator<Item = Ast<'a, AssociatedTypeBinding>> {
        self.arguments().filter_map(|argument| match argument {
            GenericArgumentView::Binding(binding) => Some(binding),
            GenericArgumentView::Type(_) => None,
        })
    }
}

impl<'a> Ast<'a, AssociatedTypeBinding> {
    required_child!(name, Name, name);
    required_child!(ty, TypeSyntax, ty);

    pub fn name_text(self) -> Option<String> {
        self.name()?.text()
    }
}

impl<'a> Ast<'a, WhereClause> {
    pub fn predicates(self) -> impl Iterator<Item = Ast<'a, WherePredicate>> {
        self.list(&self.node.predicates)
    }
}

impl<'a> Ast<'a, WherePredicate> {
    required_child!(target_type, TypeSyntax, target);
    required_child!(bounds, TraitBoundList, bounds);

    pub fn name_text(self) -> Option<String> {
        match self.target_type()?.view() {
            TypeView::Named(path) => path.text(),
            TypeView::Applied(applied) => applied.path()?.text(),
            TypeView::Never(_) => Some("!".into()),
            _ => None,
        }
    }

    pub fn name(self) -> Option<Ast<'a, Name>> {
        match self.target_type()?.view() {
            TypeView::Named(path) => path.segments().next(),
            TypeView::Applied(applied) => applied.path()?.segments().next(),
            _ => None,
        }
    }
}

impl<'a> Ast<'a, TraitBoundList> {
    pub fn bounds(self) -> impl Iterator<Item = Ast<'a, TraitRef>> {
        self.node
            .first
            .as_ref()
            .into_iter()
            .chain(
                self.node
                    .rest
                    .iter()
                    .filter_map(|bound| bound.trait_ref.as_ref()),
            )
            .map(move |node| self.with(node))
    }
}

impl<'a> Ast<'a, TraitRef> {
    required_child!(path, Path, path);

    pub fn path_text(self) -> Option<String> {
        self.path()?.text()
    }

    pub fn generic_args(self) -> Option<Ast<'a, GenericArgList>> {
        match self.node.application.as_deref()? {
            TraitApplication::Generic(args) => Some(self.with(args)),
            TraitApplication::Callable(_) => None,
        }
    }

    pub fn callable(self) -> Option<Ast<'a, CallableTrait>> {
        match self.node.application.as_deref()? {
            TraitApplication::Callable(callable) => Some(self.with(callable)),
            TraitApplication::Generic(_) => None,
        }
    }
}

impl<'a> Ast<'a, CallableTrait> {
    pub fn inputs(self) -> impl Iterator<Item = Ast<'a, TypeSyntax>> {
        self.list(&self.node.inputs)
    }

    /// An omitted arrow has no slot. A written arrow retains any missing type.
    pub fn output(self) -> Option<Required<Ast<'a, TypeSyntax>>> {
        Some(self.with_required(&self.node.output.as_ref()?.ty))
    }

    pub fn input_span(self) -> Span {
        let entries = &self.node.inputs.entries;
        let Some(first) = entries.first() else {
            let start = self.owner.lexical.span(self.node.open.index() as usize).end;
            let end = self.node.close.as_ref().map_or(start, |close| {
                self.owner.lexical.span(close.index() as usize).start
            });
            return Span::new(start, end);
        };
        let start = match &first.element {
            Required::Present(ty) => self.owner.body_span(ty.site()).start,
            Required::Missing { at } => *at as usize,
        };
        let last = entries.last().expect("nonempty input list");
        let end = if let Some(separator) = last.separator.as_ref().and_then(Required::as_ref) {
            self.owner.lexical.span(separator.index() as usize).end
        } else {
            match &last.element {
                Required::Present(ty) => self.owner.body_span(ty.site()).end,
                Required::Missing { at } => *at as usize,
            }
        };
        Span::new(start, end)
    }
}

impl<'a> Ast<'a, ParamList> {
    pub fn params(self) -> impl Iterator<Item = Ast<'a, Param>> {
        self.list(&self.node.parameters)
    }
}

impl<'a> Ast<'a, Param> {
    required_child!(name, Name, name);

    pub fn name_text(self) -> Option<String> {
        self.name()?.text()
    }

    pub fn ty(self) -> Option<Ast<'a, TypeSyntax>> {
        match &self.node.annotation {
            ParameterType::Explicit { ty, .. } => ty.as_ref().map(|ty| self.with(ty)),
            ParameterType::Receiver => None,
        }
    }
}

impl<'a> Ast<'a, FieldList> {
    pub fn fields(self) -> impl Iterator<Item = Ast<'a, Field>> {
        self.list(&self.node.fields)
    }
}

pub(crate) fn visibility_kind(view: Ast<'_, Visibility>) -> VisibilityKind {
    match view.node {
        Visibility::Private => VisibilityKind::Private,
        Visibility::Public {
            restriction: Some(restriction),
            ..
        } => match restriction
            .scope
            .as_ref()
            .map(|token| view.with(token).kind())
        {
            Some(TokenKind::CrateKw) => VisibilityKind::PublicCrate,
            Some(TokenKind::SuperKw) => VisibilityKind::PublicSuper,
            _ => VisibilityKind::Public,
        },
        Visibility::Public { .. } => VisibilityKind::Public,
    }
}

impl<'a> Ast<'a, Field> {
    required_child!(name, Name, name);
    required_child!(ty, TypeSyntax, ty);

    /// Exact `val` or `var` token. Absent if recovery skipped the binding.
    pub fn binding_span(self) -> Option<Span> {
        Some(self.with(&self.node.binding.as_ref()?.token).body_span())
    }

    pub fn name_text(self) -> Option<String> {
        self.name()?.text()
    }

    pub fn visibility(self) -> VisibilityKind {
        visibility_kind(self.with(&self.node.visibility))
    }

    pub fn writeability(self) -> Option<Writeability> {
        Some(self.node.binding.as_ref()?.writeability)
    }

    pub fn is_val(self) -> bool {
        self.writeability() == Some(Writeability::Val)
    }

    pub fn is_var(self) -> bool {
        self.writeability() == Some(Writeability::Var)
    }
}

impl<'a> Ast<'a, VariantList> {
    pub fn variants(self) -> impl Iterator<Item = Ast<'a, Variant>> {
        self.list(&self.node.variants)
    }
}

impl<'a> Ast<'a, Variant> {
    required_child!(name, Name, name);
    pub fn payload_types(self) -> Option<Ast<'a, TuplePayload>> {
        match self.node.payload.as_ref()? {
            VariantPayload::Tuple(payload) => Some(self.with(payload)),
            VariantPayload::Named(_) => None,
        }
    }

    pub fn named_payload(self) -> Option<Ast<'a, NamedPayload>> {
        match self.node.payload.as_ref()? {
            VariantPayload::Named(payload) => Some(self.with(payload)),
            VariantPayload::Tuple(_) => None,
        }
    }

    pub fn name_text(self) -> Option<String> {
        self.name()?.text()
    }
}

impl<'a> Ast<'a, NamedPayload> {
    pub fn fields(self) -> impl Iterator<Item = Ast<'a, PayloadField>> {
        self.list(&self.node.fields)
    }
}

impl<'a> Ast<'a, PayloadField> {
    required_child!(name, Name, name);
    required_child!(ty, TypeSyntax, ty);
}

impl<'a> Ast<'a, TuplePayload> {
    /// Present payload types, omitting missing slots. Use [`Self::type_entries`]
    /// when tuple positions or recovery anchors must be preserved.
    pub fn types(self) -> impl Iterator<Item = Ast<'a, TypeSyntax>> {
        self.list(&self.node.types)
    }

    /// Payload types in authored slot order, including required missing entries.
    /// For `Hole(, Point)`, this yields `Missing` at the comma followed by
    /// `Present(Point)`. Punctuation remains in `data().types.entries`.
    pub fn type_entries(self) -> impl ExactSizeIterator<Item = Required<Ast<'a, TypeSyntax>>> {
        self.node
            .types
            .entries
            .iter()
            .map(move |entry| self.with_required(&entry.element))
    }
}
