//! Sparse exact-site index. Parsing and replacement are atomic from the
//! actor's perspective; a rejected replacement cannot reset live hit counts.

use crate::vm::inspect::eval::{Expression, Template};

use super::{
    Breakpoint, BreakpointRule, DebugError, HitCondition, MAX_BREAKPOINTS, MAX_RESPONSE_BYTES,
    MAX_TEXT,
};

#[derive(Default)]
pub(super) struct BreakpointIndex(Box<[Entry]>);

struct Entry {
    site: Breakpoint,
    hits: u64,
    filter: Option<HitCondition>,
    actions: Option<Box<Actions>>,
}

struct Actions {
    condition: Option<Expression>,
    log: Option<Template>,
}

impl BreakpointIndex {
    pub(super) fn new(mut sites: Vec<Breakpoint>) -> Result<Self, DebugError> {
        if sites.len() > MAX_BREAKPOINTS {
            return Err(DebugError::TooManyBreakpoints);
        }
        sites.sort_unstable();
        sites.dedup();
        Self::compile(sites.into_iter().map(BreakpointRule::new))
    }

    pub(super) fn compile(
        rules: impl ExactSizeIterator<Item = BreakpointRule>,
    ) -> Result<Self, DebugError> {
        if rules.len() > MAX_BREAKPOINTS {
            return Err(DebugError::TooManyBreakpoints);
        }
        let mut budget = MAX_RESPONSE_BYTES;
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(rules.len())
            .map_err(|_| DebugError::Budget)?;
        for rule in rules {
            for text in rule.condition.iter().chain(&rule.log_message) {
                if text.len() > MAX_TEXT {
                    return Err(DebugError::Budget);
                }
                budget = budget.checked_sub(text.len()).ok_or(DebugError::Budget)?;
            }
            if matches!(
                rule.hit_condition,
                Some(HitCondition::Equal(0) | HitCondition::AtLeast(0) | HitCondition::Every(0))
            ) {
                return Err(DebugError::Evaluation("hit counts start at one".into()));
            }
            let actions = if rule.condition.is_some() || rule.log_message.is_some() {
                Some(Box::new(Actions {
                    condition: rule
                        .condition
                        .as_deref()
                        .map(Expression::parse)
                        .transpose()
                        .map_err(DebugError::evaluation)?,
                    log: rule
                        .log_message
                        .as_deref()
                        .map(Template::parse)
                        .transpose()
                        .map_err(DebugError::evaluation)?,
                }))
            } else {
                None
            };
            entries.push(Entry {
                site: rule.site,
                hits: 0,
                filter: rule.hit_condition,
                actions,
            });
        }
        // Multiple rules at one instruction fire in installation order.
        entries.sort_by_key(|entry| entry.site);
        Ok(Self(entries.into_boxed_slice()))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn contains(&self, site: Breakpoint) -> bool {
        self.0
            .binary_search_by_key(&site, |entry| entry.site)
            .is_ok()
    }

    pub(super) fn hits(
        &mut self,
        site: Breakpoint,
    ) -> impl Iterator<Item = (Option<&Expression>, Option<&Template>)> {
        let start = self.0.partition_point(|entry| entry.site < site);
        let tail = &mut self.0[start..];
        let count = tail.partition_point(|entry| entry.site == site);
        let entries = &mut tail[..count];
        // Budget exhaustion may stop evaluation early, but every rule at this
        // site has already observed the same dynamic occurrence.
        for entry in &mut *entries {
            entry.hits = entry.hits.saturating_add(1);
        }
        entries.iter().filter_map(|entry| {
            let matches = match entry.filter {
                None => true,
                Some(HitCondition::Equal(n)) => entry.hits == n,
                Some(HitCondition::AtLeast(n)) => entry.hits >= n,
                Some(HitCondition::Every(n)) => entry.hits.is_multiple_of(n),
            };
            let actions = entry.actions.as_deref();
            matches.then(|| {
                (
                    actions.and_then(|a| a.condition.as_ref()),
                    actions.and_then(|a| a.log.as_ref()),
                )
            })
        })
    }
}
