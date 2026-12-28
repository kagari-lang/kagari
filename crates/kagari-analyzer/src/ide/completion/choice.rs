//! Select and rank the spelling the client will actually insert.

use super::{
    CompletionCandidate, CompletionKind, CompletionRelevance, CompletionSite, Insertion,
    InsertionStyle, NameRole, SiteKind, ValueUse, context, detail,
    expected::{self, Destination},
    units, variant_of,
};
use crate::{
    file::FileQueries,
    ide::{signature::semantic, visibility::hidden_types},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
};
use kagari_sema::{
    aggregates::implementations::ImplementationSearchError,
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
    semantic::signatures::FunctionImplementation,
    typeck::{GenericBounds, members::MemberQuery},
    types::TypeSubstitution,
};
use kagari_syntax::token::TokenKind;
use kagari_types::{
    names::NameNamespace,
    ty::{Ty, TyKind},
};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Decision {
    style: InsertionStyle,
    usage: ValueUse,
    expected: Option<Destination>,
    module: ModuleIdentity,
    assumptions: GenericBounds,
    explicit: Option<Vec<Ty>>,
    expression: bool,
    terminal_type: bool,
    member: bool,
}

impl Decision {
    pub(super) fn new(
        site: &CompletionSite<'_>,
        module: ModuleView<'_>,
        file: Option<&FileQueries<'_>>,
        expected: Option<Destination>,
        style: InsertionStyle,
        usage: ValueUse,
        cancel: &CancellationToken,
    ) -> Result<Self, AnalysisError> {
        let member = matches!(site.kind, SiteKind::Member(_));
        let expression = !context::in_constant(&site.enclosing)
            && match site.kind {
                SiteKind::Member(_) => true,
                SiteKind::Names(role) | SiteKind::Path { role, .. } => {
                    role.import_namespace() == Some(NameNamespace::Value)
                }
                _ => false,
            };
        let terminal_type = matches!(
            site.kind,
            SiteKind::Names(NameRole::Type | NameRole::Bound)
                | SiteKind::Path {
                    role: NameRole::Type | NameRole::Bound,
                    ..
                }
        ) && !matches!(
            site.following,
            Some(TokenKind::Lt | TokenKind::ColonColon | TokenKind::LParen)
        );
        let assumptions = if let Some(file) = file
            && expected.is_some()
        {
            match file.method_bounds(
                &file.facts().aggregates.scope(cancel)?,
                site.replacement.start,
                cancel,
            ) {
                Ok(bounds) => bounds,
                Err(ImplementationSearchError::Cancelled) => return Err(Cancelled.into()),
                Err(ImplementationSearchError::LimitExceeded) => GenericBounds::default(),
            }
        } else {
            GenericBounds::default()
        };
        let explicit = if expression
            && (expected.is_some() || site.following == Some(TokenKind::ColonColon))
        {
            expected::explicit_arguments(module, site, file, cancel)?
        } else {
            None
        };
        Ok(Self {
            explicit,
            module: module.identity().clone(),
            style,
            usage,
            expected,
            assumptions,
            expression,
            terminal_type,
            member,
        })
    }

    pub(super) fn select(
        &self,
        view: &ProjectView,
        items: &mut Vec<CompletionCandidate>,
        methods: &HashSet<String>,
        cancel: &CancellationToken,
    ) -> Result<(), AnalysisError> {
        let mut fields = HashSet::new();

        if self.member {
            for item in items.iter() {
                cancel.check()?;
                if item.kind == CompletionKind::Field {
                    fields.insert(item.label.clone());
                }
            }
        }
        let mut selected = Vec::with_capacity(items.len());
        for mut item in items.drain(..) {
            cancel.check()?;
            if self.style == InsertionStyle::Plain {
                if item.kind == CompletionKind::Snippet {
                    continue;
                }
                if matches!(item.choice, Insertion::Template(_)) {
                    item.choice = Insertion::Plain;
                }
            }
            let collision = methods.contains(&item.label);
            if item.kind == CompletionKind::Field && collision && self.usage == ValueUse::Callee {
                continue;
            }
            self.choose(view, &mut item, collision, cancel)?;
            if item.kind == CompletionKind::Method
                && fields.contains(&item.label)
                && self.usage != ValueUse::Callee
                && (!self.style.calls() || !matches!(item.choice, Insertion::Invoke(_)))
            {
                continue;
            }
            selected.push(item);
        }
        *items = selected;
        Ok(())
    }

    pub(super) fn choose(
        &self,
        view: &ProjectView,
        item: &mut CompletionCandidate,
        collision: bool,
        cancel: &CancellationToken,
    ) -> Result<(), AnalysisError> {
        if item.unit_constructor {
            if self.expression {
                item.ty = units::value_type(
                    view,
                    item,
                    self.expected.as_ref().map(|dest| &dest.ty),
                    self.explicit.as_deref(),
                );
            }
            // Both matched and constructed values can carry private arguments
            // inferred from a public factory. Redact only the rendered detail.
            if let Some(ty) = &item.ty
                && let Some(module) = view.module_by_identity(&self.module)
            {
                let hidden = hidden_types(module, [ty], cancel)?;
                item.detail = Some(semantic::display_type(view, ty, &hidden));
            }
        }
        if let Some(expected) = &self.expected
            && item.ty.is_none()
            && variant_of(item, &expected.ty)
        {
            item.ty = Some(expected.ty.clone());
        }
        if self.terminal_type
            && matches!(
                item.kind,
                CompletionKind::Struct
                    | CompletionKind::Enum
                    | CompletionKind::TypeAlias
                    | CompletionKind::Trait
            )
            && let Some(DeclarationId::Definition(id)) = &item.declaration
            && let Some(owner) = view.module_by_identity(id.module())
        {
            // Alias targets may erase, repeat or reorder the authored binders.
            let mut arity = 0;
            for _ in owner.declarations().parameter_names(id) {
                cancel.check()?;
                arity += 1;
            }
            if arity != 0 {
                item.choice = Insertion::Apply(arity);
            }
            return Ok(());
        }
        let signature = detail::enrich(view, item, cancel)?;
        let method = item.application.take();
        if !matches!(item.choice, Insertion::Invoke(_)) {
            if let Some(expected) = &self.expected
                && item.ty.as_ref() == Some(&expected.ty)
            {
                self.rank(item, false)
            }
            return Ok(());
        }
        let can_invoke = self.expression
            && self.usage == ValueUse::Operand
            && !(item.kind == CompletionKind::Field && collision);
        let mut direct = false;
        let mut result = false;
        if let Some(expected) = &self.expected
            && !expected.ty.is_unresolved()
        {
            if item.kind == CompletionKind::Variant {
                result = item.ty.as_ref() == Some(&expected.ty);
            } else if let Some(ty) = &item.ty
                && let TyKind::Function { result: output, .. } = ty.kind()
            {
                let can_be_value = item.kind != CompletionKind::Method
                    && matches!(expected.ty.kind(), TyKind::Function { .. })
                    && signature.is_none_or(|s| s.implementation == FunctionImplementation::Script);
                let application = signature
                    .map(|s| (&s.generic_params, &s.bounds, TypeSubstitution::default()))
                    .or_else(|| {
                        method
                            .as_ref()
                            .map(|m| (&m.parameters, &m.bounds, m.receiver.clone()))
                    });
                if let Some((parameters, bounds, mut seed)) = application
                    && let Some(module) = view.module_by_identity(&self.module)
                {
                    let valid = self.explicit.as_ref().is_none_or(|args| {
                        if args.is_empty()
                            || args.len() != parameters.len()
                            || args.iter().any(Ty::is_unresolved)
                        {
                            return false;
                        }
                        seed.extend(parameters.iter().cloned().zip(args.iter().cloned()));
                        true
                    });
                    let aggregates = module.aggregates(cancel)?;
                    let query = MemberQuery {
                        aggregates: &aggregates.scope(cancel)?,
                        receiver: &expected.ty,
                        assumptions: &self.assumptions,
                        cancel,
                    };
                    let fits = |template| match query.application_matches(
                        template,
                        parameters,
                        bounds,
                        seed.clone(),
                    ) {
                        Ok(matches) => Ok(matches),
                        Err(ImplementationSearchError::Cancelled) => Err(Cancelled),
                        Err(ImplementationSearchError::LimitExceeded) => Ok(false),
                    };
                    direct = valid && can_be_value && fits(ty)?;
                    result = valid && !direct && can_invoke && self.style.calls() && fits(output)?;
                } else if self.explicit.is_none() {
                    direct = can_be_value && ty == &expected.ty;
                    result = output.as_ref() == &expected.ty;
                }
            }
        }
        // Preserve call intent through owner agreement even when the client
        // will receive just a prefix. Only inserted delimiters merit a boost.
        if !can_invoke || direct {
            item.choice = Insertion::Plain;
        }
        let invoke = self.style.calls() && matches!(item.choice, Insertion::Invoke(_));
        if direct
            || (result && (invoke || item.kind == CompletionKind::Variant && !self.expression))
        {
            self.rank(item, invoke)
        }
        Ok(())
    }

    fn rank(&self, item: &mut CompletionCandidate, invocation: bool) {
        item.relevance =
            if self.expected.as_ref().and_then(|e| e.name.as_ref()) == Some(&item.label) {
                CompletionRelevance::ExpectedNamed
            } else if invocation && item.kind != CompletionKind::Variant {
                CompletionRelevance::ExpectedCall
            } else if item.relevance == CompletionRelevance::Local {
                CompletionRelevance::ExpectedLocal
            } else {
                CompletionRelevance::Expected
            };
    }
}
