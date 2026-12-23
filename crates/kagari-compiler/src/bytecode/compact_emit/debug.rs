use crate::bytecode::compact_emit::{
    EmitError, check_cancel, check_limit, function_error,
    slots::{Slot, Slots},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::DebugLocal;
use kagari_mir::{
    analysis::{PointAnalysis, SlotSet},
    debug::MirLocalDebugInfo,
    function::MirFunction,
    ids::LocalId,
};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

pub(super) struct Watches<'a> {
    function: &'a MirFunction,
    locals: Vec<Watch<'a>>,
    previous: Option<Observation<'a>>,
    shadowing: Option<Shadowing<'a>>,
    intervals: Vec<WatchInterval<'a>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Observation<'a> {
    scope: usize,
    visible: &'a SlotSet,
}

struct Watch<'a> {
    local: &'a MirLocalDebugInfo,
    name: &'a str,
    slot: Slot,
    start: Option<usize>,
}

struct WatchInterval<'a> {
    name: &'a str,
    slot: Slot,
    points: Range<usize>,
}

struct Shadowing<'a> {
    names: Vec<&'a str>,
    winners: HashMap<&'a str, LocalId>,
}

impl Shadowing<'_> {
    fn select(
        &mut self,
        function: &MirFunction,
        scope: usize,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        // Resolve the name before checking initialization or storage. An
        // unavailable inner binding must not expose a different outer value.
        self.winners.clear();
        let mut cursor = Some(scope);
        while let Some(index) = cursor {
            check_cancel(cancel)?;
            let scope = &function.debug.lexical_scopes[index];
            if let Some(local) = scope.local {
                self.add(local);
            }
            cursor = scope.parent;
        }
        // User parameters follow the captured bindings in the parameter list.
        for param in function.params.iter().rev() {
            check_cancel(cancel)?;
            self.add(param.local);
        }
        Ok(())
    }

    fn add(&mut self, local: LocalId) {
        let name = self.names[local.index()];
        if !name.is_empty() {
            self.winners.entry(name).or_insert(local);
        }
    }
}

impl<'a> Watches<'a> {
    pub(super) fn new(
        function: &'a MirFunction,
        slots: &Slots,
        captures: usize,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        let mut capture_names = HashMap::new();
        for (param, binding) in function.params[..captures]
            .iter()
            .zip(&function.debug.captured_bindings)
        {
            check_cancel(cancel)?;
            capture_names.insert(param.local, binding.name.as_str());
        }
        let mut locals = Vec::new();
        let mut names = vec![""; function.locals.len()];
        let mut seen = HashSet::new();
        let mut has_shadowing = false;
        for local in &function.debug.locals {
            check_cancel(cancel)?;
            let name = capture_names
                .get(&local.local)
                .copied()
                .unwrap_or(&local.name);
            if name.is_empty() {
                continue;
            }
            names[local.local.index()] = name;
            has_shadowing |= !seen.insert(name);
            if let Some(slot) = slots.local_if_materialized(local.local) {
                locals.push(Watch {
                    local,
                    name,
                    slot,
                    start: None,
                });
            }
        }
        Ok(Self {
            function,
            locals,
            previous: None,
            shadowing: has_shadowing.then_some(Shadowing {
                names,
                winners: HashMap::new(),
            }),
            intervals: vec![],
        })
    }

    /// Observe lexical bindings before instruction expansion.
    pub(super) fn observe(
        &mut self,
        position: usize,
        scope: usize,
        point: &'a PointAnalysis,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        if self.locals.is_empty() {
            return Ok(());
        }
        let observed = Some(Observation {
            scope,
            visible: point.debug_available(),
        });
        if self.previous != observed {
            self.transition(position, observed, cancel)?;
            self.previous = observed;
        }
        Ok(())
    }

    fn transition(
        &mut self,
        end: usize,
        observed: Option<Observation<'_>>,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        if let (Some(shadowing), Some(point)) = (&mut self.shadowing, observed)
            && self.previous.is_none_or(|last| last.scope != point.scope)
        {
            shadowing.select(self.function, point.scope, cancel)?;
        }
        // Emit only lexical winners. Compact's backward Watch liveness still
        // retains hidden refs needed by an interval after the shadow ends.
        for watch in &mut self.locals {
            check_cancel(cancel)?;
            if observed.is_some_and(|point| point.visible.contains_local(watch.local.local))
                && self.shadowing.as_ref().is_none_or(|shadowing| {
                    shadowing.winners.get(watch.name) == Some(&watch.local.local)
                })
            {
                watch.start.get_or_insert(end);
            } else if let Some(start) = watch.start.take()
                && start < end
            {
                check_limit(
                    self.intervals.len() + 1,
                    u32::MAX as usize,
                    "compact debug local count",
                )
                .map_err(|error| function_error(self.function, watch.local.span, error))?;
                self.intervals.push(WatchInterval {
                    name: watch.name,
                    slot: watch.slot,
                    points: start..end,
                });
            }
        }
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        pcs: &[usize],
        cancel: &CancellationToken,
    ) -> Result<Vec<DebugLocal>, EmitError> {
        let end = pcs.len() - 1;
        self.transition(end, None, cancel)?;
        // Relative transfers can widen after the instruction layout is built.
        self.intervals
            .into_iter()
            .map(|local| {
                check_cancel(cancel)?;
                Ok(DebugLocal {
                    name: local.name.to_owned(),
                    bank: local.slot.bank,
                    slot: local.slot.index as u16,
                    pcs: pcs[local.points.start] as u32..pcs[local.points.end] as u32,
                })
            })
            .collect()
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::{Slots, Watches};
    use crate::tests::common;
    use kagari_base::cancellation::CancellationToken;
    use std::iter;

    #[test]
    fn lexical_watches_span_a_widened_branch_and_its_edge_copies() {
        let cancel = CancellationToken::default();
        let input =
            common::bare_program("fn main(flag: bool, n: i32) -> i32 { if flag { n } else { 0 } }");
        let module = common::lower_root(&input, &Default::default()).unwrap();
        let function = &module.functions[0];
        let entry = module
            .analysis(function.id)
            .unwrap()
            .block(function.entry)
            .unwrap();
        let branch = entry.terminator();
        assert!(branch.live().contains_local(function.params[1].local));
        let slots = Slots::new(function, None, false, &cancel).unwrap();
        // Model a two-word branch and two edge copies, then the same binding
        // live again. Boundaries are instruction ordinals until relaxation.
        let mut watches = Watches::new(function, &slots, 0, &cancel).unwrap();
        watches.observe(0, 0, branch, &cancel).unwrap();
        watches.observe(3, 0, branch, &cancel).unwrap();
        let ranges = watches.finish(&[0, 2, 3, 4, 5, 6], &cancel).unwrap();
        let actual = ranges.into_iter().filter(|r| r.name == "n").map(|r| r.pcs);
        assert!(actual.eq(iter::once(0..6)));
    }
}
