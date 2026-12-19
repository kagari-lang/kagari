//! Completion of registered compiler attributes and lint policy spellings.

use super::{CompletionCandidate, CompletionKind};
use kagari_lint::{
    policy::{POLICY_ATTRIBUTES, POLICY_NAMESPACE, attribute_level},
    registry::RULES,
};
use kagari_sema::{db::ModuleView, language::SOURCE_ATTRIBUTES};
use kagari_types::language::is_language_module;

pub(super) fn candidates(segments: &[&str], module: ModuleView<'_>) -> Vec<CompletionCandidate> {
    let attribute = |name: &str| CompletionCandidate::plain(name, CompletionKind::Attribute);
    match segments {
        [] => {
            let roles = is_language_module(module.identity());
            let mut result = SOURCE_ATTRIBUTES
                .iter()
                .copied()
                .filter(|name| roles || *name != "lang")
                .map(attribute)
                .collect::<Vec<_>>();
            result.push(attribute(POLICY_NAMESPACE));
            result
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
