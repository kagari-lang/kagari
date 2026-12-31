//! Sparse exact-site index. Parsing and replacement are atomic from the
//! actor's perspective; a rejected replacement cannot reset live hit counts.

use std::{iter, sync::Weak};

use crate::vm::inspect::eval::{Expression, Template};

use super::{
    Breakpoint, BreakpointRule, BreakpointTarget, DebugError, DebugSources, HitCondition,
    MAX_BREAKPOINTS, MAX_RESPONSE_BYTES, MAX_TEXT, SourceBreakpoint,
};

type Binding = (Breakpoint, usize);

#[derive(Default)]
pub(super) struct BreakpointIndex {
    entries: Box<[Entry]>,
    exact: Vec<Binding>,
    counters: Vec<(u64, usize)>,
    session: Weak<()>,
    logical: Vec<(SourceBreakpoint, usize)>,
    resolved: Vec<Binding>,
    selected: Option<(u64, u32)>,
}

struct Entry {
    hits: u64,
    filter: Option<HitCondition>,
    actions: Option<Box<Actions>>,
}

struct Actions {
    condition: Option<Expression>,
    log: Option<Template>,
}

fn matches_at(bindings: &[Binding], site: Breakpoint) -> &[Binding] {
    let tail = &bindings[bindings.partition_point(|b| b.0 < site)..];
    &tail[..tail.partition_point(|b| b.0 == site)]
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
        let mut exact = Vec::new();
        let mut counters = Vec::new();
        let mut logical = Vec::new();
        for rule in rules {
            let ordinal = entries.len();
            if let Some(id) = rule.counter_id {
                counters.try_reserve(1).map_err(|_| DebugError::Budget)?;
                counters.push((id, ordinal));
            }
            match rule.target {
                BreakpointTarget::Instruction(site) => {
                    exact.try_reserve(1).map_err(|_| DebugError::Budget)?;
                    exact.push((site, ordinal));
                }
                BreakpointTarget::Source(mut source) => {
                    if source.path.is_empty() || source.line == 0 || source.column == Some(0) {
                        return Err(DebugError::Unavailable);
                    }
                    if source.path.len() > MAX_TEXT {
                        return Err(DebugError::Budget);
                    }
                    budget = budget
                        .checked_sub(source.path.len())
                        .ok_or(DebugError::Budget)?;
                    source.path.shrink_to_fit();
                    logical.try_reserve(1).map_err(|_| DebugError::Budget)?;
                    logical.push((source, ordinal));
                }
            }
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
                hits: 0,
                filter: rule.hit_condition,
                actions,
            });
        }
        exact.sort_unstable();
        counters.sort_unstable();
        if counters.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err(DebugError::Evaluation(
                "duplicate breakpoint counter ID".into(),
            ));
        }
        let mut resolved = Vec::new();
        resolved
            .try_reserve_exact(logical.len())
            .map_err(|_| DebugError::Budget)?;
        Ok(Self {
            entries: entries.into_boxed_slice(),
            counters,
            session: Weak::new(),
            exact,
            logical,
            resolved,
            selected: None,
        })
    }

    // Detach and replacement may coalesce before the actor runs again.
    pub(super) fn inherit(&mut self, previous: &Self, session: &Weak<()>) {
        if self.counters.is_empty() {
            return;
        }
        self.session = session.clone();
        if !previous.session.ptr_eq(session) {
            return;
        }
        let mut old = previous.counters.iter().peekable();
        for &(id, index) in &self.counters {
            while old.next_if(|&&(key, _)| key < id).is_some() {}
            if let Some(&(_, from)) = old.next_if(|&&(key, _)| key == id) {
                self.entries[index].hits = previous.entries[from].hits;
            }
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.selected = None;
    }

    // Only one definition executes at a time. Rebind the logical slots in
    // place, keeping both parsed actions and hit counters across selections.
    pub(super) fn bind(&mut self, site: Breakpoint, sources: Option<&dyn DebugSources>) {
        let body = (site.image_id, site.body_index);
        if self.logical.is_empty() || self.selected == Some(body) {
            return;
        }
        let Some(sources) = sources else { return };
        self.resolved.clear();
        for (source, ordinal) in &self.logical {
            if let Some(pc) = sources.resolve(body.0, body.1, source) {
                self.resolved.push((Breakpoint { pc, ..site }, *ordinal));
            }
        }
        self.resolved.sort_unstable();
        self.selected = Some(body);
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn contains(&self, site: Breakpoint) -> bool {
        self.exact.binary_search_by_key(&site, |b| b.0).is_ok()
            || self.resolved.binary_search_by_key(&site, |b| b.0).is_ok()
    }

    pub(super) fn hits(
        &mut self,
        site: Breakpoint,
    ) -> impl Iterator<Item = (Option<&Expression>, Option<&Template>)> {
        let mut exact = matches_at(&self.exact, site);
        let mut resolved = matches_at(&self.resolved, site);
        // Budget exhaustion may stop evaluation early, but every rule at this
        // site has already observed the same dynamic occurrence.
        for &(_, index) in exact.iter().chain(resolved) {
            let entry = &mut self.entries[index];
            entry.hits = entry.hits.saturating_add(1);
        }
        // Merge by installation ordinal, even when both kinds hit one word.
        let entries = &self.entries;
        iter::from_fn(move || {
            let next = match (exact.first(), resolved.first()) {
                (Some(a), Some(b)) if a < b => &mut exact,
                (_, Some(_)) => &mut resolved,
                _ => &mut exact,
            };
            Some(&entries[next.split_off_first()?.1])
        })
        .filter_map(|entry| {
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
