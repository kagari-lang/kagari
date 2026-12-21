//! Optional findings receive levels here; language diagnostics never enter this policy.

use crate::{Finding, FindingKind, LintError, attributes, registry::LintId};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
    span::Span,
};
use kagari_hir::hir::attribute::{AttributeFact, AttributeForm, AttributeTarget, AttributeValue};
use kagari_sema::db::ModuleView;
use kagari_source::{
    diagnostic::Severity, identity::FileSpan, literal::decode_string_literal,
    presentation::DiagnosticRecord,
};
use serde::Deserialize;
use std::{cmp::Reverse, collections::BTreeMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Allow,
    Warn,
    Deny,
}

/// The tool namespace and its recognized policy attribute names.
pub const POLICY_NAMESPACE: &str = "tool";

/// Unqualified policy attribute names and the levels they apply.
pub const POLICY_ATTRIBUTES: [(&str, Level); 3] = [
    ("allow", Level::Allow),
    ("warn", Level::Warn),
    ("deny", Level::Deny),
];

/// Finds the policy level for a two-segment attribute name.
pub fn attribute_level(namespace: &str, name: &str) -> Option<Level> {
    if namespace != POLICY_NAMESPACE {
        return None;
    }
    POLICY_ATTRIBUTES
        .iter()
        .find_map(|(spelling, level)| (*spelling == name).then_some(*level))
}

/// External levels never mutate or invalidate semantic analysis inputs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    pub configured: BTreeMap<LintId, Level>,
    pub overrides: BTreeMap<LintId, Level>,
    pub deny_warnings: bool,
}

pub(crate) struct Scope {
    module: ModuleIdentity,
    inherited: Option<ModuleIdentity>,
    location: FileSpan,
    order: usize,
    level: Level,
    rules: Vec<LintId>,
}

pub(crate) fn scopes(
    file: &ModuleView<'_>,
    mut errors: Option<&mut Vec<Finding>>,
    cancel: &CancellationToken,
) -> Result<Vec<Scope>, LintError> {
    // Policy scopes are projected from HIR's typed attribute attachments.
    let mut scopes = Vec::new();
    for (attribute, span) in file.lowered().module.attributes() {
        cancel.check()?;
        let Some(level) = attribute
            .name
            .split_once("::")
            .and_then(|(namespace, name)| attribute_level(namespace, name))
        else {
            continue;
        };
        let site =
            attributes::policy_site(file, attribute.target).map_err(LintError::ModuleIdentity)?;
        if errors.is_none() && site.module.is_none() {
            continue;
        }
        let rules = match attribute.target {
            AttributeTarget::Item(_)
            | AttributeTarget::Use(_)
            | AttributeTarget::AssociatedConst { .. }
            | AttributeTarget::AssociatedType { .. } => arguments(attribute),
            AttributeTarget::Field(_) | AttributeTarget::Variant(_) => {
                Err("lint policy requires a supported declaration target".into())
            }
        };
        let rules = match rules {
            Ok(rules) => rules,
            Err(message) => {
                if let Some(errors) = errors.as_deref_mut() {
                    errors.push(Finding {
                        kind: FindingKind::InvalidPolicy,
                        span: file.source().span(span),
                        message,
                        labels: Vec::new(),
                    });
                }
                continue;
            }
        };
        if let Some(location) = file.source().span(site.declaration) {
            scopes.push(Scope {
                module: file.source().module_identity().clone(),
                inherited: site.module,
                location,
                order: span.start,
                level,
                rules,
            });
        }
    }
    Ok(scopes)
}

fn arguments(attribute: &AttributeFact) -> Result<Vec<LintId>, String> {
    let invalid = || {
        format!(
            "{} expects one or more positional string rule IDs",
            attribute.name
        )
    };
    let AttributeForm::Arguments(args) = &attribute.form else {
        return Err(invalid());
    };
    if args.is_empty() {
        return Err(invalid());
    }
    args.iter()
        .map(|arg| {
            if arg.name.is_some() {
                return Err(invalid());
            }
            let AttributeValue::Literal(value) = &arg.value else {
                return Err(invalid());
            };
            let name = decode_string_literal(value).map_err(|_| invalid())?;
            LintId::parse(&name).ok_or_else(|| format!("unknown lint rule `{name}`"))
        })
        .collect()
}

pub(crate) fn order_scopes(scopes: &mut [Scope]) {
    scopes.sort_by_key(|scope| {
        (
            scope
                .inherited
                .as_ref()
                .map_or(scope.module.path_len(), ModuleIdentity::path_len),
            scope.inherited.is_none(),
            Reverse(scope.location.range.end - scope.location.range.start),
            scope.order,
        )
    });
}

/// Keep only the last matching source override. An absent override must
/// continue to follow project configuration on every replay.
pub(crate) fn apply_source(
    scopes: &[Scope],
    module: &ModuleIdentity,
    findings: &mut [Finding],
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for finding in findings {
        cancel.check()?;
        let (FindingKind::Rule { rule, source_level }, Some(span)) =
            (&mut finding.kind, finding.span)
        else {
            continue;
        };
        for scope in scopes.iter().rev() {
            cancel.check()?;
            if !scope.rules.contains(&rule.id) {
                continue;
            }
            let inherited = scope
                .inherited
                .as_ref()
                .is_some_and(|parent| module.is_within(parent));
            let local = scope.location.file == span.file
                && scope.location.revision == span.revision
                && contains(scope.location.range, span.range);
            if inherited || local {
                *source_level = Some(scope.level);
                break;
            }
        }
    }
    Ok(())
}

impl Policy {
    pub(super) fn diagnostic(&self, finding: &Finding) -> Option<DiagnosticRecord> {
        let (severity, note) = match finding.kind {
            FindingKind::InvalidPolicy => (
                Severity::Error,
                "invalid policy was not applied; required language diagnostics are never suppressed",
            ),
            FindingKind::Rule { rule, source_level } => {
                let level = self
                    .overrides
                    .get(&rule.id)
                    .copied()
                    .or(source_level)
                    .or_else(|| self.configured.get(&rule.id).copied())
                    .unwrap_or(rule.default_level);
                let severity = match level {
                    Level::Allow => return None,
                    Level::Warn if !self.deny_warnings => Severity::Warning,
                    Level::Warn | Level::Deny => Severity::Error,
                };
                (severity, rule.limitation)
            }
        };
        Some(DiagnosticRecord {
            severity,
            code: finding.code().into(),
            slug: None,
            truncated: false,
            span: finding.span,
            message: finding.message.clone(),
            notes: vec![note.into()],
            helps: Vec::new(),
            suggestions: Vec::new(),
            labels: finding.labels.clone(),
        })
    }
}

fn contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}
