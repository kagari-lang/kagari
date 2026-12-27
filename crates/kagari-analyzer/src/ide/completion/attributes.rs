//! Completion of registered compiler attributes and lint policy spellings.

use super::{CompletionCandidate, CompletionKind, context::CompletionSite};
use kagari_lint::{
    policy::{POLICY_ATTRIBUTES, POLICY_NAMESPACE, attribute_level},
    registry::RULES,
};
use kagari_sema::{
    db::ModuleView,
    language::{DERIVABLE, SOURCE_ATTRIBUTES},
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
                    "lang" => roles,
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
            result.push(attribute(POLICY_NAMESPACE));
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
        ["derive"] => {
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
        [POLICY_NAMESPACE] => POLICY_ATTRIBUTES
            .iter()
            .map(|(name, _)| attribute(name))
            .collect(),
        [namespace, name] if attribute_level(namespace, name).is_some() => RULES
            .iter()
            .map(|rule| {
                let mut candidate = attribute(rule.name);
                candidate.insertion = Some(format!("\"{}\"", rule.name));
                candidate
            })
            .collect(),
        _ => Vec::new(),
    }
}
