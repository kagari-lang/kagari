//! Completion of registered compiler attributes and lint policy spellings.

use super::{CompletionCandidate, CompletionKind, context::CompletionSite};
use kagari_lint::registry::{LintId, RULES};
use kagari_sema::{
    db::ModuleView,
    language::{DERIVABLE, LintAttribute, SOURCE_ATTRIBUTES},
};
use kagari_syntax::{ast::visit::NodeRef, token::TokenKind};
use kagari_types::language::is_language_module;

// An unfinished attribute can have no item yet. Once attached, use the
// physical syntax owner even when Normal has excluded it from the HIR.
fn test_controls(site: &CompletionSite<'_>) -> (bool, bool) {
    let nodes = &site.enclosing;
    let Some(body) = nodes
        .iter()
        .rposition(|node| matches!(node, NodeRef::ModuleBody(_)))
    else {
        return (false, false);
    };
    match &nodes[body + 1..] {
        [] | [NodeRef::Error(_)] => (true, true),
        [NodeRef::FnDef(function), NodeRef::Attribute(_), ..] => {
            (true, !function.is_async() && !function.is_native())
        }
        [_, NodeRef::Attribute(_), ..] => (true, false),
        _ => (false, false),
    }
}

pub(super) fn candidates(
    segments: &[&str],
    module: ModuleView<'_>,
    site: &CompletionSite<'_>,
) -> Vec<CompletionCandidate> {
    let attribute = |name: &str| CompletionCandidate::plain(name, CompletionKind::Attribute);
    let member = site
        .enclosing
        .iter()
        .any(|node| matches!(node, NodeRef::FieldList(_) | NodeRef::VariantList(_)));
    match segments {
        [] => {
            let roles = is_language_module(module.identity());
            let (condition, marker) = test_controls(site);
            let arguments = site.following == Some(TokenKind::LParen)
                || site.enclosing.iter().any(|node| {
                    matches!(node, NodeRef::Attribute(attribute) if attribute.args().is_some())
                });
            let mut result = SOURCE_ATTRIBUTES
                .iter()
                .copied()
                .filter(|name| match *name {
                    "derive" => !member,
                    "lang" => roles && !member,
                    "test" => marker && !arguments,
                    "cfg" => condition,
                    _ => true,
                })
                .map(|name| {
                    let mut candidate = attribute(name);
                    if name == "cfg" && !arguments {
                        candidate.insertion = Some("cfg(test)".into());
                    }
                    candidate
                })
                .collect::<Vec<_>>();
            result.extend(LintAttribute::ALL.map(|(name, _)| attribute(name)));
            result
        }
        ["cfg"]
            if site
                .previous
                .is_some_and(|token| token.lexical_kind() == TokenKind::LParen)
                && test_controls(site).0 =>
        {
            vec![attribute("test")]
        }
        ["derive"] if !member => {
            let args = site.enclosing.iter().rev().find_map(|node| match node {
                NodeRef::AttributeArgs(args) => Some(*args),
                _ => None,
            });
            if args.is_none()
                && !site
                    .previous
                    .is_some_and(|token| token.lexical_kind() == TokenKind::LParen)
            {
                return Vec::new();
            }
            let mut available: Vec<_> =
                DERIVABLE.into_iter().map(|p| attribute(p.name())).collect();
            for argument in args
                .into_iter()
                .flat_map(|args| args.arguments())
                .filter(|arg| arg.body_span() != site.replacement)
            {
                available.retain(|item| item.label != argument.source_text());
            }
            available
        }
        [name] if LintAttribute::parse(name).is_some() => {
            if !site.previous.is_some_and(|token| {
                matches!(token.lexical_kind(), TokenKind::LParen | TokenKind::Comma)
            }) {
                return Vec::new();
            }
            let mut available: Vec<_> = RULES
                .iter()
                .filter(|rule| *name != "expect" || rule.id != LintId::UnfulfilledLintExpectations)
                .map(|rule| attribute(rule.name))
                .collect();
            let mut reason = false;
            let mut earlier = false;
            for node in &site.enclosing {
                if let NodeRef::AttributeArgs(args) = node {
                    for arg in args
                        .arguments()
                        .filter(|arg| arg.body_span() != site.replacement)
                    {
                        let before = arg.body_span().end <= site.replacement.start;
                        if arg.data().key.is_some() {
                            if before {
                                return Vec::new();
                            }
                            reason = true;
                        } else {
                            earlier |= before;
                            available.retain(|item| item.label != arg.source_text());
                        }
                    }
                }
            }
            if earlier && !reason && site.following != Some(TokenKind::Comma) {
                let mut key = attribute("reason");
                key.insertion = Some("reason = \"\"".into());
                available.push(key);
            }
            available
        }
        _ => Vec::new(),
    }
}
