//! Suspicious uses of checked patterns, not additional pattern admission rules.

use super::push;
use crate::{Finding, registry::LintId, usage::eligible_body};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::{
    hir::{
        expr::{Condition, ExprKind},
        ids::{BodyOwner, HirOwner, LocalId, PatternId},
        item::function::FunctionKind,
        pattern::PatternKind,
    },
    imports::SourceItem,
};
use kagari_sema::{AnalyzedModule, resolver::resolved::ResolvedName};
use kagari_types::names::NameNamespace;
use std::collections::{HashMap, HashSet};

pub(super) fn collect(
    facts: &AnalyzedModule,
    shorthand: &HashSet<usize>,
    out: &mut Vec<Finding>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let module = &facts.lowered.module;
    if !shorthand.is_empty() {
        check_shorthand(facts, shorthand, out, cancel)?;
    }
    let mut constants = HashMap::new();
    for (id, expr) in module.nodes.expressions() {
        cancel.check()?;
        match expr.kind {
            ExprKind::If { condition, .. } => {
                check_condition(facts, condition, "if val", out, cancel)?
            }
            ExprKind::While { condition, .. } => {
                check_condition(facts, condition, "while val", out, cancel)?
            }
            ExprKind::Match { arms, .. } => {
                let HirOwner::Body(owner @ BodyOwner::Function(function)) = id.owner() else {
                    continue;
                };
                if matches!(
                    module.headers.functions[function.index()].kind,
                    FunctionKind::Local { .. }
                ) || !eligible_body(facts, id.owner())
                {
                    continue;
                }
                for arm in arms.iter() {
                    cancel.check()?;
                    if let Some((name, local)) = constant_candidate(facts, arm.pattern) {
                        constants.insert((owner, name), local);
                    }
                }
            }
            _ => {}
        }
    }
    if constants.is_empty() {
        return Ok(());
    }
    // Module lookup cannot see an intervening lexical declaration. Rather
    // than replay resolution, require a unique binder in a non-local body.
    for binding in facts.names.bindings() {
        cancel.check()?;
        let key = (binding.owner, binding.name.as_str());
        if let Some(&local) = constants.get(&key)
            && binding.resolved != ResolvedName::Local(local)
        {
            constants.remove(&key);
        }
    }
    for ((_, name), local) in constants {
        cancel.check()?;
        if let Some(span) = facts.lowered.source.span(module.local_span(local)) {
            push(
                LintId::SuspiciousPattern,
                span,
                format!(
                    "`{name}` binds the matched value; it shadows the constant instead of comparing it"
                ),
                out,
            );
        }
    }
    Ok(())
}

fn constant_candidate(facts: &AnalyzedModule, pattern: PatternId) -> Option<(&str, LocalId)> {
    let nodes = &facts.lowered.module.nodes;
    let PatternKind::Name { local } = nodes.pattern(pattern).kind else {
        return None;
    };
    if facts.names.pattern_constructor(pattern).is_some() {
        return None;
    }
    let name = nodes.local(local).name;
    let target = facts
        .names
        .items
        .lookup(name, NameNamespace::Value)?
        .target()?;
    matches!(target.source()?.item, SourceItem::Const(_)).then_some((name, local))
}

fn check_shorthand(
    facts: &AnalyzedModule,
    shorthand: &HashSet<usize>,
    out: &mut Vec<Finding>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let nodes = &facts.lowered.module.nodes;
    // HIR expands shorthand to a name. Only the syntax field knows whether
    // the author wrote `token` or `token: token`. Visit all alternatives.
    for (id, pattern) in nodes.patterns() {
        cancel.check()?;
        if let PatternKind::Name { local } = pattern.kind
            && facts.names.pattern_constructor(id).is_some()
            && shorthand.contains(&nodes.local_span(local).start)
            && eligible_body(facts, id.owner())
            && let Some(span) = facts.lowered.source.span(nodes.local_span(local))
        {
            let name = nodes.local(local).name;
            push(
                LintId::SuspiciousPattern,
                span,
                format!(
                    "field shorthand `{name}` matches a constructor instead of binding the field"
                ),
                out,
            );
        }
    }
    Ok(())
}

fn check_condition(
    facts: &AnalyzedModule,
    condition: Condition,
    keyword: &str,
    out: &mut Vec<Finding>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let nodes = &facts.lowered.module.nodes;
    if let Condition::Binding { pattern, .. } = condition
        && eligible_body(facts, pattern.owner())
        && facts.names.pattern_is_irrefutable(nodes, pattern)
        && !explicit_constructor(facts, pattern, cancel)?
        && let Some(span) = facts.lowered.source.span(nodes.pattern_span(pattern))
    {
        let mut message =
            format!("irrefutable `{keyword}` pattern matches every value of the initializer");
        if matches!(nodes.pattern(pattern).kind, PatternKind::Name { .. })
            && facts.names.pattern_constructor(pattern).is_some()
        {
            message.push_str("; the unit constructor binds nothing");
        }
        push(LintId::SuspiciousPattern, span, message, out);
    }
    Ok(())
}

fn explicit_constructor(
    facts: &AnalyzedModule,
    pattern: PatternId,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let nodes = &facts.lowered.module.nodes;
    match nodes.pattern(pattern).kind {
        PatternKind::EnumVariant { .. } => Ok(true),
        PatternKind::Struct { .. } => {
            // A constructor-only shorthand gets the more specific field finding.
            let mut binds = false;
            nodes.visit_pattern_names(pattern, &mut |id, _| {
                cancel.check()?;
                binds |= facts.names.pattern_constructor(id).is_none();
                Ok::<_, Cancelled>(())
            })?;
            Ok(!binds)
        }
        _ => Ok(false),
    }
}
