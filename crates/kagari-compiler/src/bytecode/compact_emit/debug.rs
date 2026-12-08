use crate::bytecode::compact_emit::{
    EmitError, check_cancel, check_limit, function_error,
    slots::{Slot, Slots},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::program::DebugLocal;
use kagari_exec::decode_limits::MAX_TABLE_RECORDS;
use kagari_mir::{
    analysis::{PointAnalysis, SlotSet},
    debug::MirLocalDebugInfo,
    function::MirFunction,
};
use std::{collections::HashMap, ops::Range};

pub(super) struct Watches<'a> {
    function: &'a MirFunction,
    locals: Vec<Watch<'a>>,
    previous: Option<&'a SlotSet>,
    intervals: Vec<WatchInterval<'a>>,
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

impl<'a> Watches<'a> {
    pub(super) fn new(
        function: &'a MirFunction,
        slots: &Slots,
        captures: usize,
        cancel: &CancellationToken,
    ) -> Result<Self, EmitError> {
        let mut names = HashMap::new();
        for (param, binding) in function.params[..captures]
            .iter()
            .zip(&function.debug.captured_bindings)
        {
            check_cancel(cancel)?;
            names.insert(param.local, binding.name.as_str());
        }
        let mut locals = Vec::new();
        for local in &function.debug.locals {
            check_cancel(cancel)?;
            let name = names.get(&local.local).copied().unwrap_or(&local.name);
            if !name.is_empty()
                && let Some(slot) = slots.local_if_materialized(local.local)
            {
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
            intervals: vec![],
        })
    }

    /// Observe at MIR operation boundaries before expansion. The optimizer
    /// fuses no binding introductions, and ordinary locals keep dedicated slots.
    pub(super) fn observe(
        &mut self,
        position: usize,
        point: &'a PointAnalysis,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        let visible = Some(point.debug_available());
        if !self.locals.is_empty() && self.previous != visible {
            self.transition(position, visible, cancel)?;
            self.previous = visible;
        }
        Ok(())
    }

    fn transition(
        &mut self,
        end: usize,
        visible: Option<&SlotSet>,
        cancel: &CancellationToken,
    ) -> Result<(), EmitError> {
        for watch in &mut self.locals {
            check_cancel(cancel)?;
            if visible.is_some_and(|set| set.contains_local(watch.local.local)) {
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
        self.transition(pcs.len() - 1, None, cancel)?;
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
