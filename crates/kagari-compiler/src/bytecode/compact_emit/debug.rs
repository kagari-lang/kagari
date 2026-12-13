use crate::bytecode::compact_emit::{
    EmitError, check_cancel, check_limit, function_error,
    slots::{Slot, Slots},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::DebugLocal;
use kagari_exec::decode_limits::MAX_TABLE_RECORDS;
use kagari_mir::{
    analysis::{PointAnalysis, SafepointKind, SlotSet},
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
    release: bool,
    previous: Option<Observation<'a>>,
    transfer_end: Option<usize>,
    shadowing: Option<Shadowing<'a>>,
    intervals: Vec<WatchInterval<'a>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Observation<'a> {
    scope: usize,
    visible: &'a SlotSet,
    demand: Option<&'a SlotSet>,
}

impl Observation<'_> {
    fn available(self, local: LocalId) -> bool {
        self.visible.contains_local(local)
            && self.demand.is_none_or(|live| live.contains_local(local))
    }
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
        release: bool,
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
            release,
            previous: None,
            transfer_end: None,
            shadowing: has_shadowing.then_some(Shadowing {
                names,
                winners: HashMap::new(),
            }),
            intervals: vec![],
        })
    }

    /// Observe before expansion. A Release range ends with demand for this
    /// local, even if its name remains in scope or a forwarded copy lives on.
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
        // A branch's live-in set is a union of both arms. After the first
        // physical instruction, edge copies can overwrite a home on the arm
        // that no longer needs it. Don't pin that slot for a watch. Delay the
        // cut until we know whether the transfer emitted any instructions.
        if let Some(end) = self.transfer_end.take()
            && end < position
        {
            self.transition(end, None, cancel)?;
            self.previous = None;
        }
        if self.release && point.safepoint() == SafepointKind::ControlFlow {
            self.transfer_end = Some(position + 1);
        }
        let observed = Some(Observation {
            scope,
            visible: point.debug_available(),
            demand: self.release.then(|| point.live()),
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
            if observed.is_some_and(|point| point.available(watch.local.local))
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
                    MAX_TABLE_RECORDS,
                    "compact debug locals",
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
        self.transition(self.transfer_end.unwrap_or(end).min(end), None, cancel)?;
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

    #[test]
    fn release_does_not_extend_branch_watches_over_edge_copies() {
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
        for release in [false, true] {
            let mut watches = Watches::new(function, &slots, 0, release, &cancel).unwrap();
            watches.observe(0, 0, branch, &cancel).unwrap();
            watches.observe(3, 0, branch, &cancel).unwrap();
            let ranges = watches.finish(&[0, 2, 3, 4, 5, 6], &cancel).unwrap();
            let mut actual = ranges.into_iter().filter(|r| r.name == "n").map(|r| r.pcs);
            if release {
                assert_eq!(actual.next(), Some(0..2));
                assert_eq!(actual.next(), Some(4..5));
            } else {
                assert_eq!(actual.next(), Some(0..6));
            }
            assert_eq!(actual.next(), None);
        }
    }
}
