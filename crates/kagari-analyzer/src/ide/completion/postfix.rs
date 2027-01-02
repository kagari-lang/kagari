//! Member keywords and checked rewrites. Only rewrites consume the receiver.

mod evidence;
mod syntax;

use super::{
    CompletionCandidate, CompletionKind, Insertion,
    context::{CompletionSite, ValueUse},
};
use crate::{
    file::FileQueries,
    ide::{
        cursor,
        enum_arms::{ArmPlan, Selection, plan_enum_arms},
        imports::conflicts::scope_has_name,
    },
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
use kagari_hir::hir::ids::BodyOwner;
use kagari_sema::{
    aggregates::{CatalogView, protocols::ClosedIteration},
    analysis::error::AnalysisError,
    db::ProjectView,
};
use kagari_source::identity::FileSpan;
use kagari_syntax::{ast::visit::NodeRef, token::TokenKind};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{collections::HashSet, sync::Arc};

pub(super) const MAX_MATCH_ARMS: usize = 64;

/// One atomic candidate for agreement, before either edit is rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostfixPlan {
    pub operation: Operation,
    pub operand: FileSpan,
    pub suffix: Span,
    boundary: Boundary,
    evidence: Arc<evidence::Evidence>,
}

impl PostfixPlan {
    pub fn needs_semicolon(&self) -> bool {
        matches!(
            self.boundary,
            Boundary::Tail { .. } | Boundary::BeforeNextStatement { .. }
        ) && !matches!(
            self.operation,
            Operation::If | Operation::For(_) | Operation::Match(_)
        )
    }

    /// Adjacent to the primary edit; includes the dot, never the terminator.
    pub fn deletion(&self) -> Span {
        Span::new(self.operand.range.start, self.suffix.start)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    If,
    Not,
    Val(String),
    Var(String),
    Return,
    For(Box<Iteration>),
    Match(Box<MatchPlan>),
}

impl Operation {
    pub fn preview(&self) -> &'static str {
        match self {
            Self::If => "if expr { … }",
            Self::Not => "!expr",
            Self::Val(_) => "val name = expr;",
            Self::Var(_) => "var name = expr;",
            Self::Return => "return expr;",
            Self::For(_) => "for _ in expr { … }",
            Self::Match(_) => "match expr { … }",
        }
    }
}

/// The applied type is retained in the common operand evidence. Keep the
/// enum, path and placeholder identities private but part of agreement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchPlan(ArmPlan);

impl MatchPlan {
    /// `None` requests an empty body, never a prefix of an exhaustive list.
    pub fn arms(&self) -> Option<&[String]> {
        self.0.expansion.as_ref().map(|arms| arms.parts.as_slice())
    }
}

/// Semantic and physical implementation identities must agree independently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iteration {
    selection: ClosedIteration,
    origins: [FileSpan; 2],
}

impl Iteration {
    fn checked(
        view: &ProjectView,
        catalog: &CatalogView<'_>,
        ty: &Ty,
        cancel: &CancellationToken,
    ) -> Option<Self> {
        let selection = catalog.closed_iteration(ty, cancel)?;
        let location = |id: &DefinitionId| {
            view.module_by_identity(id.module())?
                .implementation_location(id)
        };
        let origins = [
            location(&selection.into.implementation)?,
            location(&selection.next.implementation)?,
        ];
        Some(Self { selection, origins })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Value,
    Statement { semicolon: Span },
    BeforeNextStatement { next: Span },
    Tail { close: Span },
}

pub(super) fn candidates(
    view: &ProjectView,
    site: &CompletionSite<'_>,
    file: &FileQueries<'_>,
    catalog: &CatalogView<'_>,
    expected: Option<&Ty>,
    cancel: &CancellationToken,
    items: &mut Vec<CompletionCandidate>,
) -> Result<(), AnalysisError> {
    let wants = |label: &str| label.starts_with(site.prefix);
    if !["if", "not", "val", "var", "return", "for", "match"]
        .into_iter()
        .any(wants)
    {
        return Ok(());
    }
    let Some(syntax) = syntax::operand(site, file, expected, cancel) else {
        return Ok(());
    };
    let Some(operand) = file.module.source().span(syntax.operand) else {
        return Ok(());
    };
    let Some(evidence) = evidence::checked(view, file, catalog, &syntax, cancel) else {
        return Ok(());
    };
    let evidence = Arc::new(evidence);
    let mut offer = |label, operation, boundary| {
        let mut item = CompletionCandidate::plain(label, CompletionKind::Snippet);
        item.choice = Insertion::Postfix(Box::new(PostfixPlan {
            operation,
            operand,
            suffix: site.replacement,
            boundary,
            evidence: Arc::clone(&evidence),
        }));
        items.push(item);
    };
    let ty = evidence.ty();
    if let Some((_, boundary)) = syntax.direct
        && let Some(BodyOwner::Function(function)) = file.body_owner()
        && let Some(signature) = file.facts().typed.signatures().function(function)
        && signature.return_type == *ty
    {
        offer("return", Operation::Return, boundary);
    }
    if evidence.return_only {
        return Ok(());
    }
    let Some(boundary) = syntax.boundary else {
        return Ok(());
    };
    let mut offer = |label, operation| offer(label, operation, boundary);
    // Without the protocol the checker has a built-in bool fallback.
    if wants("not")
        && *ty == Ty::builtin(BuiltinType::Bool)
        && catalog
            .language_trait(Protocol::Not)
            .is_none_or(|interface| catalog.exclusively_intrinsic(&interface, ty, cancel))
    {
        offer("not", Operation::Not);
    }
    if boundary == Boundary::Value {
        return Ok(());
    }
    if wants("if") && *ty == Ty::builtin(BuiltinType::Bool) {
        offer("if", Operation::If);
    }
    // Field receivers are inferred without an expected type, just like
    // unannotated initializers. No contextual coercion survives checked().
    if (wants("val") || wants("var"))
        && let Some(name) = fresh_name(site, file, cancel)
    {
        if wants("val") {
            offer("val", Operation::Val(name.clone()));
        }
        if wants("var") {
            offer("var", Operation::Var(name));
        }
    }
    if wants("for")
        && let Some(iteration) = Iteration::checked(view, catalog, ty, cancel)
    {
        offer("for", Operation::For(Box::new(iteration)));
    }
    // The enclosing field (or recovered match) is replaced at the same
    // expression depth. Reserve the same arm headroom as the explicit action.
    if wants("match")
        && matches!(ty.kind(), TyKind::Enum(_))
        && cursor::match_arms_fit(
            site.enclosing
                .iter()
                .copied()
                .fold(cursor::limits(file.module), cursor::inside),
        )
        && let Some(plan) = plan_enum_arms(
            view,
            file,
            catalog,
            ty,
            syntax.operand.start,
            Selection::Interactive {
                max_arms: MAX_MATCH_ARMS,
            },
            cancel,
        )?
    {
        offer("match", Operation::Match(Box::new(MatchPlan(plan))));
    }
    Ok(())
}

fn fresh_name(
    site: &CompletionSite<'_>,
    file: &FileQueries<'_>,
    cancel: &CancellationToken,
) -> Option<String> {
    let BodyOwner::Function(function) = file.body_owner()? else {
        return None;
    };
    let signature = file.facts().typed.signatures().function(function)?;
    // Include later uses, nested bindings and names inside interpolation,
    // not just locals visible immediately before the insertion.
    let callable = site
        .enclosing
        .iter()
        .find(|node| matches!(node, NodeRef::FnDef(_) | NodeRef::MethodDef(_)))?;
    let mut taken = HashSet::new();
    for token in callable.tokens() {
        cancel.check().ok()?;
        if token.lexical_kind() == TokenKind::Ident && token.text().starts_with("extracted") {
            taken.insert(token.text());
        }
    }
    let names = file.module.names();
    for name in names
        .catalog
        .scope_spellings(&names.items)
        .chain(signature.generic_params.iter().map(|p| p.name.as_str()))
    {
        cancel.check().ok()?;
        if name.starts_with("extracted") {
            taken.insert(name);
        }
    }
    let mut name = String::from("extracted");
    let mut suffix = 0usize;
    while taken.contains(name.as_str()) || scope_has_name(file.module, &name) {
        cancel.check().ok()?;
        suffix = suffix.checked_add(1)?;
        name = format!("extracted{suffix}");
    }
    Some(name)
}

pub(super) fn await_candidate(
    site: &CompletionSite<'_>,
    file: &FileQueries<'_>,
    receiver: &Ty,
) -> Option<CompletionCandidate> {
    let declarations = file.facts().declarations;
    let output = declarations.await_output(receiver)?;
    let accepts = match site.value_use() {
        ValueUse::Operand => true,
        ValueUse::Callee => matches!(output.kind(), TyKind::Function { .. }),
        ValueUse::Place | ValueUse::Qualifier => false,
    };
    if !accepts || !cursor::async_context(&site.enclosing, file) {
        return None;
    }
    let mut item = CompletionCandidate::plain("await", CompletionKind::Keyword);
    if !output.is_unresolved() {
        item.ty = Some(output.clone());
        item.detail = Some(declarations.display_type(output));
    }
    Some(item)
}
