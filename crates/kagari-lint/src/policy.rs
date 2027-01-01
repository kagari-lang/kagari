//! Optional findings receive levels here; language diagnostics never enter this policy.

use crate::{
    Finding, FindingKind, LintError, attributes,
    registry::{LintId, Stage},
    usage::eligible_body,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
    span::Span,
};
use kagari_hir::hir::{
    attribute::{AttributeFact, AttributeForm, AttributeValue},
    ids::{BodyOwner, HirOwner},
    item::Item,
};
use kagari_sema::{db::ModuleView, language::LintAttribute};
use kagari_source::{
    diagnostic::Severity, identity::FileSpan, literal::decode_string_literal_with_cancellation,
    presentation::DiagnosticRecord,
};
use serde::Deserialize;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    iter, slice,
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Allow,
    Warn,
    Deny,
}

/// Winning source directive retained independently of the semantic snapshot.
pub(crate) struct SourcePolicy {
    level: Level,
    reason: Option<Arc<str>>,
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
    site: FileSpan,
    directive: LintAttribute,
    reason: Option<Arc<str>>,
    rules: Vec<ScopedRule>,
    selected: bool,
}

struct ScopedRule {
    id: LintId,
    matched: bool,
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
        let Some(directive) = LintAttribute::parse(&attribute.name) else {
            continue;
        };
        let site =
            attributes::policy_site(file, attribute.target).map_err(LintError::ModuleIdentity)?;
        if errors.is_none() && site.module.is_none() {
            continue;
        }
        let (rules, reason) = match arguments(attribute, directive, cancel)? {
            Ok(parsed) => parsed,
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
        if let Some(location) = file.source().span(site.declaration)
            && let Some(span) = file.source().span(span)
        {
            scopes.push(Scope {
                module: file.source().module_identity().clone(),
                inherited: site.module,
                location,
                site: span,
                selected: errors.is_some(),
                directive,
                reason,
                rules,
            });
        }
    }
    Ok(scopes)
}

type Arguments = (Vec<ScopedRule>, Option<Arc<str>>);

fn arguments(
    attribute: &AttributeFact,
    directive: LintAttribute,
    cancel: &CancellationToken,
) -> Result<Result<Arguments, String>, Cancelled> {
    let invalid = || {
        format!(
            "{} expects one or more lint names and an optional trailing string reason",
            attribute.name
        )
    };
    let AttributeForm::Arguments(args) = &attribute.form else {
        return Ok(Err(invalid()));
    };
    let mut rules = Vec::new();
    let mut reason = None;
    for (i, arg) in args.iter().enumerate() {
        cancel.check()?;
        match (arg.name.as_deref(), &arg.value) {
            (None, AttributeValue::Path(name)) => {
                let Some(id) = LintId::parse(name) else {
                    return Ok(Err(format!("unknown lint rule `{name}`")));
                };
                if directive == LintAttribute::Expect && id == LintId::UnfulfilledLintExpectations {
                    return Ok(Err(
                        "an expectation cannot target unfulfilled_lint_expectations".into(),
                    ));
                }
                if rules.iter().any(|rule: &ScopedRule| rule.id == id) {
                    return Ok(Err(format!("duplicate lint rule `{name}`")));
                }
                rules.push(ScopedRule { id, matched: false });
            }
            (Some("reason"), AttributeValue::Literal(text)) if i + 1 == args.len() => {
                let Ok(decoded) = decode_string_literal_with_cancellation(text, cancel)? else {
                    return Ok(Err(invalid()));
                };
                reason = Some(Arc::from(decoded));
            }
            _ => return Ok(Err(invalid())),
        }
    }
    if rules.is_empty() {
        return Ok(Err(invalid()));
    }
    Ok(Ok((rules, reason)))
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
            scope.site.range.start,
        )
    });
}

/// Keep only the last matching source override. An absent override must
/// continue to follow project configuration on every replay.
pub(crate) fn apply_source(
    scopes: &mut [Scope],
    module: &ModuleIdentity,
    findings: &mut [Finding],
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for finding in findings {
        cancel.check()?;
        let (FindingKind::Rule { rule, source, .. }, Some(span)) =
            (&mut finding.kind, finding.span)
        else {
            continue;
        };
        for scope in scopes.iter_mut().rev() {
            cancel.check()?;
            let Some(entry) = scope.rules.iter_mut().find(|r| r.id == rule.id) else {
                continue;
            };
            let inherited = scope
                .inherited
                .as_ref()
                .is_some_and(|parent| module.is_within(parent));
            let local = scope.location.file == span.file
                && scope.location.revision == span.revision
                && contains(scope.location.range, span.range);
            if inherited || local {
                entry.matched = true;
                let level = match scope.directive {
                    LintAttribute::Allow | LintAttribute::Expect => Level::Allow,
                    LintAttribute::Warn => Level::Warn,
                    LintAttribute::Deny => Level::Deny,
                };
                *source = Some(SourcePolicy {
                    level,
                    reason: scope.reason.clone(),
                });
                break;
            }
        }
    }
    Ok(())
}

/// Check only executed scopes. A file-only lint request may inherit an
/// expectation from an unopened parent, but cannot disprove it.
pub(crate) fn finish_expectations(
    scopes: &mut [Scope],
    selected: &[ModuleView<'_>],
    findings: &mut Vec<Finding>,
    cancel: &CancellationToken,
) -> Result<(), LintError> {
    if !scopes
        .iter()
        .any(|s| s.selected && s.directive == LintAttribute::Expect)
    {
        return Ok(());
    }
    let mut coverage = BTreeMap::new();
    for file in selected {
        cancel.check()?;
        coverage.insert(file.identity(), Coverage::collect(file, cancel)?);
    }
    let mut missing = Vec::new();
    for scope in scopes
        .iter()
        .filter(|s| s.selected && s.directive == LintAttribute::Expect)
    {
        cancel.check()?;
        for entry in scope.rules.iter().filter(|r| !r.matched) {
            let rule = entry.id.rule();
            let executed = if let Some(parent) = &scope.inherited {
                let mut ran = false;
                for (module, checks) in &coverage {
                    cancel.check()?;
                    if module.is_within(parent) && checks.ran(entry.id, None) {
                        ran = true;
                        break;
                    }
                }
                ran
            } else {
                coverage[&scope.module].ran(entry.id, Some(scope.location.range))
            };
            if !executed {
                continue;
            }
            let mut message = format!("expected lint `{}` did not occur", rule.name);
            if let Some(reason) = &scope.reason {
                message.push_str(": ");
                message.push_str(reason);
            }
            missing.push((
                scope.module.clone(),
                Finding {
                    kind: FindingKind::Rule {
                        rule: LintId::UnfulfilledLintExpectations.rule(),
                        source: None,
                        unfulfilled: Some(entry.id),
                    },
                    span: Some(scope.site),
                    message,
                    labels: Vec::new(),
                },
            ));
        }
    }
    for (module, mut finding) in missing {
        apply_source(scopes, &module, slice::from_mut(&mut finding), cancel)?;
        findings.push(finding);
    }
    Ok(())
}

/// The body rules share one eligibility predicate. Index checked body
/// starts once per module so sibling expectations need only range queries.
struct Coverage {
    declarations: bool,
    bodies: BTreeSet<usize>,
}

impl Coverage {
    fn collect(file: &ModuleView<'_>, cancel: &CancellationToken) -> Result<Self, LintError> {
        let declarations = file.declarations_eligible(cancel)?;
        let mut bodies = BTreeSet::new();
        if declarations {
            let facts = file.analyze(cancel)?.facts();
            let module = &facts.lowered.module;
            let functions = module
                .headers
                .functions
                .iter()
                .map(|f| (BodyOwner::Function(f.id), Item::Function(f.id)));
            let statics = module
                .headers
                .statics
                .iter()
                .map(|s| (BodyOwner::Static(s.id), Item::Static(s.id)));
            for (owner, item) in functions.chain(statics) {
                cancel.check()?;
                if eligible_body(facts, HirOwner::Body(owner)) {
                    bodies.insert(module.item_site(item).full.start);
                }
            }
        }
        Ok(Self {
            declarations,
            bodies,
        })
    }

    fn ran(&self, id: LintId, range: Option<Span>) -> bool {
        match id {
            LintId::UnusedBinding
            | LintId::UnusedParameter
            | LintId::UnnecessaryVar
            | LintId::SuspiciousPattern => range.map_or(!self.bodies.is_empty(), |span| {
                self.bodies.range(span.start..span.end).next().is_some()
            }),
            _ => id.rule().stage == Stage::Syntax || self.declarations,
        }
    }
}

impl Policy {
    pub(super) fn diagnostic(&self, finding: &Finding) -> Option<DiagnosticRecord> {
        let mut reason = None;
        let (severity, note) = match &finding.kind {
            FindingKind::InvalidPolicy => (
                Severity::Error,
                "invalid policy was not applied; required language diagnostics are never suppressed",
            ),
            FindingKind::Rule {
                rule,
                source,
                unfulfilled,
            } => {
                if unfulfilled.is_some_and(|id| self.overrides.contains_key(&id)) {
                    return None;
                }
                let level = self
                    .overrides
                    .get(&rule.id)
                    .copied()
                    .or_else(|| {
                        source.as_ref().map(|source| {
                            reason = source.reason.as_deref();
                            source.level
                        })
                    })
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
            notes: iter::once(note.to_owned())
                .chain(reason.map(str::to_owned))
                .collect(),
            helps: Vec::new(),
            suggestions: Vec::new(),
            labels: finding.labels.clone(),
        })
    }
}

fn contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}
