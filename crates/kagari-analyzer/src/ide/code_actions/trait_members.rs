//! Insert all available stubs for a missing trait implementation.

use crate::{
    AnalyzerQueries,
    ide::{
        code_actions::{EditPlan, EditTarget},
        imports::SourceEdit,
        trait_stubs,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind, span::Span};
use kagari_sema::{analysis::error::AnalysisError, db::ProjectView, declarations::DeclarationId};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    source::SourceFile,
};
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    kind::SyntaxKind,
};
use std::collections::{BTreeMap, HashMap};

type Evidence<'a> = HashMap<(DefinitionKind, &'a str), &'a Diagnostic>;

/// Selected diagnostics from one physical file in one project view. Sema
/// reports missing members on the exact full span of their owning impl.
#[derive(Default)]
pub struct TraitFixes<'a> {
    groups: BTreeMap<(usize, usize), Evidence<'a>>,
}

impl<'a> TraitFixes<'a> {
    /// Returns whether this diagnostic belongs to the trait repair family.
    pub fn record(&mut self, diagnostic: &'a Diagnostic) -> bool {
        let Some(span) = diagnostic.span else {
            return false;
        };
        let member = match &diagnostic.kind {
            DiagnosticKind::TraitMethodMismatch { method_name, .. } => {
                (DefinitionKind::Method, method_name.as_str())
            }
            DiagnosticKind::InvalidAssociatedType { name, .. } => {
                (DefinitionKind::AssociatedType, name.as_str())
            }
            DiagnosticKind::InvalidAssociatedConst { name, .. } => {
                (DefinitionKind::Const, name.as_str())
            }
            _ => return false,
        };
        self.groups
            .entry((span.start, span.end))
            .or_default()
            .insert(member, diagnostic);
        true
    }

    /// Render each checked impl once. Retain a triggering diagnostic whose
    /// member is actually repaired, so single-trigger resolve can replay it.
    pub fn plans(
        self,
        view: &ProjectView,
        source: &SourceFile,
        cancel: &CancellationToken,
    ) -> Result<Vec<(&'a Diagnostic, EditPlan)>, AnalysisError> {
        let mut plans = Vec::new();
        for ((start, end), evidence) in self.groups {
            cancel.check()?;
            if let Some(plan) = missing(view, source, Span::new(start, end), &evidence, cancel)? {
                plans.push(plan);
            }
        }
        Ok(plans)
    }
}

fn missing<'a>(
    view: &ProjectView,
    source: &SourceFile,
    span: Span,
    evidence: &Evidence<'a>,
    cancel: &CancellationToken,
) -> Result<Option<(&'a Diagnostic, EditPlan)>, AnalysisError> {
    let Some(module) = view.queries().analysis_at(source.id(), span.start) else {
        return Ok(None);
    };
    let Some(missing) = trait_stubs::missing_members(view, module, span, cancel)? else {
        return Ok(None);
    };
    let Some(trigger) = missing.stubs.iter().find_map(|stub| {
        let DeclarationId::Definition(id) = &stub.declaration.id else {
            return None;
        };
        let diagnostic = *evidence.get(&(id.kind()?, id.name()?))?;
        if let DiagnosticKind::TraitMethodMismatch { trait_name, .. } = &diagnostic.kind
            && trait_name.as_str() != missing.contract.name
        {
            return None;
        }
        Some(diagnostic)
    }) else {
        return Ok(None);
    };
    let syntax = module.syntax();
    let closing = NodeRef::ModuleBody(syntax.body())
        .children()
        .find_map(|node| {
            if !matches!(node, NodeRef::ImplBlock(_)) || node.body_span() != span {
                return None;
            }
            node.elements()
                .into_iter()
                .rev()
                .find_map(|element| match element {
                    ElementRef::Token(token) if token.kind() == SyntaxKind::RBrace => {
                        Some(token.span().start)
                    }
                    _ => None,
                })
        });
    let DeclarationId::Definition(contract) = missing.contract.id else {
        return Ok(None);
    };
    let stubs = missing
        .stubs
        .into_iter()
        .map(|stub| stub.source)
        .collect::<Vec<_>>();
    Ok(closing.map(|offset| {
        (
            trigger,
            EditPlan {
                title: format!("Implement missing {} members", missing.contract.name),
                target: Some(EditTarget::Declaration(contract, missing.contract.origin)),
                edits: vec![insert_members(source.text(), span.start, offset, &stubs)],
            },
        )
    }))
}

fn insert_members(text: &str, impl_start: usize, close: usize, members: &[String]) -> SourceEdit {
    let close_line = text[..close].rfind('\n').map_or(0, |end| end + 1);
    let impl_line = text[..impl_start].rfind('\n').map_or(0, |end| end + 1);
    let prefix = &text[impl_line..impl_start];
    let prefix = &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()];
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut insertion = String::new();
    let inline = !text[close_line..close].trim().is_empty();
    let start = if inline {
        insertion.push_str(newline);
        close
    } else {
        close_line
    };
    for member in members {
        insertion.push_str(prefix);
        insertion.push_str("    ");
        insertion.push_str(member);
        insertion.push_str(newline);
    }
    if inline {
        insertion.push_str(prefix);
    }
    SourceEdit {
        span: Span::new(start, start),
        text: insertion,
    }
}
