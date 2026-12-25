//! Binding repairs use the same resolved names as references and the linter.

use super::EditPlan;
use crate::{
    AnalyzerQueries,
    file::SelectedBody,
    ide::{imports::SourceEdit, references::BindingRenames},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_hir::hir::{expr::ops::BinaryOp, place::PlaceKind, stmt::StmtKind};
use kagari_sema::{
    analysis::error::AnalysisError,
    builtin::surface,
    db::{ModuleView, ProjectView},
    resolver::resolved::ResolvedName,
};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    token::TokenKind,
};
use kagari_types::ty::{Ty, TyKind};

pub(super) fn unused(
    renames: &BindingRenames<'_>,
    source: &SourceFile,
    span: Span,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    let Some(name) = source.text().get(span.start..span.end) else {
        return Ok(None);
    };
    let replacement = format!("_{name}");
    let Some(uses) = renames.plan(span, Some(&replacement), cancel)? else {
        return Ok(None);
    };
    let mut edits = Vec::new();
    for &span in uses {
        cancel.check()?;
        edits.push(SourceEdit {
            span,
            text: replacement.clone(),
        });
    }
    Ok(Some(EditPlan {
        title: format!("Rename `{name}` to `{replacement}`"),
        edits,
        target: None,
    }))
}

pub(super) fn allow_assignment(
    view: &ProjectView,
    source: &SourceFile,
    assignment: Span,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    let Some(module) = view.queries().analysis_at(source.id(), assignment.start) else {
        return Ok(None);
    };
    let Some(body) = SelectedBody::at(module, assignment.start, cancel)? else {
        return Ok(None);
    };
    let file = body.queries(cancel);
    let Some(owner) = file.body_owner() else {
        return Ok(None);
    };
    let facts = file.facts();
    let nodes = &facts.lowered.module.nodes;
    let mut selected = None;
    for (id, span) in nodes.body_place_sites(owner) {
        cancel.check()?;
        if span == assignment && matches!(nodes.place(id).kind, PlaceKind::Name(_)) {
            selected = facts.names.place_resolution(id);
            break;
        }
    }
    let Some(binding @ ResolvedName::Local(local)) = selected else {
        return Ok(None);
    };
    // A mutable capture is shared storage. Changing an immutable capture
    // can change what an existing closure or async block observes.
    for (id, _) in nodes.body_expression_sites(owner) {
        cancel.check()?;
        if facts.names.closure_captures(id).contains(&binding) {
            return Ok(None);
        }
    }
    let types = facts.typed.type_table();
    let mut found = false;
    for (_, statement) in nodes.body_statements(owner) {
        cancel.check()?;
        let StmtKind::Assign { target, op, value } = statement.kind else {
            continue;
        };
        if facts.names.place_resolution(target).as_ref() != Some(&binding) {
            continue;
        }
        let (Some(lhs), Some(rhs)) = (types.place_type(target), types.expr_type(value)) else {
            return Ok(None);
        };
        if !compatible(&lhs, &rhs, op) {
            return Ok(None);
        }
        found |= nodes.place_span(target) == assignment;
    }
    if !found {
        return Ok(None);
    }
    keyword(
        module,
        source,
        nodes.local_span(local),
        TokenKind::ValKw,
        cancel,
    )
}

// Sema retains operand types but skips operator and mismatch diagnostics
// for an unwritable target. Admit only known assignment pairs.
fn compatible(lhs: &Ty, rhs: &Ty, op: Option<BinaryOp>) -> bool {
    if lhs.is_unresolved() || rhs.is_unresolved() {
        return false;
    }
    let integer = |ty: &Ty| matches!(ty.kind(), TyKind::Builtin(b) if b.integer_layout().is_some());
    match op {
        None => lhs == rhs,
        Some(BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem) => {
            surface::supports_arithmetic(lhs, rhs)
        }
        Some(BinaryOp::Shl | BinaryOp::Shr) => integer(lhs) && integer(rhs),
        Some(BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor) => lhs == rhs && integer(lhs),
        _ => false,
    }
}

/// A keyword applies to an entire pattern. Only a single initialized name
/// has the same extent as the evidence for the individual binding.
pub(super) fn keyword(
    module: ModuleView<'_>,
    source: &SourceFile,
    name: Span,
    expected: TokenKind,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    let mut keyword = None;
    module.syntax().visit_owned(&mut |node| {
        let span = node.body_span();
        if cancel.check().is_err() || span.start > name.start || name.end > span.end {
            return false;
        }
        if let NodeRef::BindingStmt(stmt) = node
            && stmt
                .pattern()
                .is_some_and(|pattern| pattern.body_span() == name)
            && stmt.initializer().is_some()
            && stmt
                .data()
                .initializer
                .as_ref()
                .is_some_and(|init| init.else_clause.is_none())
            && stmt.data().terminator.as_ref().is_some()
        {
            keyword = node
                .elements()
                .into_iter()
                .find_map(|element| match element {
                    ElementRef::Token(token) if token.lexical_kind() == expected => {
                        Some(token.span())
                    }
                    _ => None,
                });
            return false;
        }
        true
    });
    cancel.check()?;
    let (Some(span), Some(name)) = (keyword, source.text().get(name.start..name.end)) else {
        return Ok(None);
    };
    let (old, new) = if expected == TokenKind::VarKw {
        ("var", "val")
    } else {
        ("val", "var")
    };
    Ok(Some(EditPlan {
        title: format!("Change `{old}` to `{new}` for `{name}`"),
        edits: vec![SourceEdit {
            span,
            text: new.into(),
        }],
        target: None,
    }))
}
