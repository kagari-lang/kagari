//! Optional findings receive levels here; language diagnostics never enter this policy.

use crate::{Finding, LintError, attributes, registry::LintId};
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
    mut errors: Option<&mut Vec<DiagnosticRecord>>,
    cancel: &CancellationToken,
) -> Result<Vec<Scope>, LintError> {
    // Policy scopes are projected from HIR's typed attribute attachments.
    let mut scopes = Vec::new();
    for (attribute, span) in file.lowered().module.attributes() {
        cancel.check()?;
        let level = match attribute.name.as_str() {
            "tool::allow" => Level::Allow,
            "tool::warn" => Level::Warn,
            "tool::deny" => Level::Deny,
            _ => continue,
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
                    errors.push(DiagnosticRecord {
                        severity: Severity::Error,
                        code: "KG_LINT_POLICY".into(),
                        slug: None,
                        span: file.source().span(span),
                        message,
                        notes: vec![
                            "invalid policy was not applied; required language diagnostics are never suppressed".into(),
                        ],
                        labels: Vec::new(),
                        helps: Vec::new(),
                        suggestions: Vec::new(),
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

pub(crate) fn apply(
    policy: &Policy,
    scopes: &mut [Scope],
    findings: Vec<Finding>,
    cancel: &CancellationToken,
) -> Result<Vec<DiagnosticRecord>, Cancelled> {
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
    let mut records = Vec::new();
    for finding in findings {
        cancel.check()?;
        let mut level = policy
            .configured
            .get(&finding.id)
            .copied()
            .unwrap_or(finding.id.rule().default_level);
        for scope in scopes
            .iter()
            .filter(|scope| scope.rules.contains(&finding.id))
        {
            cancel.check()?;
            let inherited = scope
                .inherited
                .as_ref()
                .is_some_and(|module| finding.module.is_within(module));
            let local = scope.location.file == finding.span.file
                && scope.location.revision == finding.span.revision
                && contains(scope.location.range, finding.span.range);
            if inherited || local {
                level = scope.level;
            }
        }
        level = policy.overrides.get(&finding.id).copied().unwrap_or(level);
        let severity = match level {
            Level::Allow => continue,
            Level::Warn if !policy.deny_warnings => Severity::Warning,
            Level::Warn | Level::Deny => Severity::Error,
        };
        records.push(DiagnosticRecord {
            severity,
            code: finding.id.rule().name.into(),
            slug: None,
            span: Some(finding.span),
            message: finding.message,
            notes: finding.notes,
            helps: Vec::new(),
            suggestions: Vec::new(),
            labels: Vec::new(),
        });
    }
    Ok(records)
}

fn contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}
