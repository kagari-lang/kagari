use std::{collections::VecDeque, mem, sync::Arc};

use kagari_base::observe;
use kagari_exec::abi::representation::ValueType;

use crate::{
    analysis::{BlockAnalysis, FunctionAnalysis, PointAnalysis, SafepointKind, SlotSet},
    function::MirFunction,
    ids::BlockId,
    instruction::Instruction,
    verify::{
        Context, MirVerificationError, MirVerificationErrorKind,
        flow::{self, ControlFlow, Initialization, Matrix},
    },
};

const MAX_RETAINED_BYTES: usize = 64 * 1024 * 1024;
const MAX_ANALYSIS_WORK: usize = 100_000_000;

/// Per-function bounds on iterative analysis work and slot snapshot payloads.
/// Block matrices are bounded by their own dimensions and never retained.
#[derive(Default)]
pub(super) struct Budget {
    retained_bytes: usize,
    work: usize,
}

impl Budget {
    fn save(
        &mut self,
        slots: &mut SlotSet,
        words: &[u64],
        context: Context<'_>,
    ) -> Result<(), MirVerificationError> {
        slots.save(
            words,
            |payload| self.retain(payload, context),
            || context.error(MirVerificationErrorKind::Allocation),
        )
    }

    fn retain(&mut self, payload: usize, context: Context<'_>) -> Result<(), MirVerificationError> {
        let bytes = self.retained_bytes.saturating_add(payload);
        context.limit(bytes, MAX_RETAINED_BYTES, "MIR retained analysis bytes")?;
        self.retained_bytes = bytes;
        Ok(())
    }

    pub(super) fn work(
        &mut self,
        count: usize,
        context: Context<'_>,
    ) -> Result<(), MirVerificationError> {
        context.check_cancel()?;
        self.work = self.work.saturating_add(count);
        context.limit(self.work, MAX_ANALYSIS_WORK, "MIR analysis work")
    }
}

pub(super) fn try_capacity<T>(
    len: usize,
    context: Context<'_>,
) -> Result<Vec<T>, MirVerificationError> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(len)
        .map_err(|_| context.error(MirVerificationErrorKind::Allocation))?;
    Ok(result)
}

pub(super) fn scratch_row(
    words: usize,
    context: Context<'_>,
) -> Result<Vec<u64>, MirVerificationError> {
    let mut row = try_capacity(words, context)?;
    row.resize(words, 0);
    Ok(row)
}

pub(super) fn build(
    function: &MirFunction,
    inspect_locals: bool,
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<FunctionAnalysis, MirVerificationError> {
    let _stage = observe::span("mir.analysis");
    let initialized = flow::initialize(function, context, budget)?;
    let mut blocks = build_points(function, &initialized, inspect_locals, context, budget)?;
    let (control, mut entries) = initialized.finish();
    // Forward initialization will not be read again. Reuse its allocation for
    // the backward liveness fixed point, which has the same row dimensions.
    entries.clear();
    live_entries(function, control, &mut entries, context, budget)?;
    record_liveness(function, &mut blocks, entries, context, budget)?;
    observe::count("mir.retained_bytes", budget.retained_bytes);
    observe::count("mir.analysis_work", budget.work);
    Ok(FunctionAnalysis { blocks })
}

fn build_points(
    function: &MirFunction,
    initialized: &Initialization,
    inspect_locals: bool,
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<Vec<BlockAnalysis>, MirVerificationError> {
    let words = (function.temps.len() + function.locals.len()).div_ceil(64);
    let empty = SlotSet::empty(function.temps.len(), function.locals.len());
    let mut state = scratch_row(words, context)?;
    let has_debug_locals = inspect_locals && !function.debug.locals.is_empty();
    let debug_words = if has_debug_locals { words } else { 0 };
    let mut params = scratch_row(debug_words, context)?;
    if has_debug_locals {
        for param in &function.params {
            flow::insert(&mut params, function.temps.len() + param.local.index());
        }
    }
    let mut visible = scratch_row(debug_words, context)?;
    let unavailable = Arc::new(empty.clone());
    let mut blocks = try_capacity(function.blocks.len(), context)?;
    let entry = function.entry.index();
    let mut logical_offset = function.blocks[entry].instructions.len() + 1;
    for (index, block) in function.blocks.iter().enumerate() {
        let context = Context {
            block: Some(BlockId::new(index)),
            ..context
        };
        let reachable = initialized.control.reachable[index];
        if reachable {
            initialized.entry(function, index, &mut state);
        }
        let start = if index == entry {
            0
        } else {
            let start = logical_offset;
            logical_offset += block.instructions.len() + 1;
            start
        };
        let mut points = try_capacity(block.instructions.len() + 1, context)?;
        let mut cached_scope = None;
        let mut debug_available = unavailable.clone();
        for (offset, &scope) in block
            .instruction_scopes
            .iter()
            .chain(block.terminator_scope.iter())
            .enumerate()
        {
            context.check_cancel()?;
            let instruction = block.instructions.get(offset);
            if reachable && has_debug_locals && cached_scope != Some(scope) {
                budget.work(words + 1, context)?;
                visible.copy_from_slice(&params);
                let mut cursor = Some(scope);
                while let Some(index) = cursor {
                    budget.work(1, context)?;
                    let scope = &function.debug.lexical_scopes[index];
                    if let Some(local) = scope.local {
                        let slot = function.temps.len() + local.index();
                        if flow::contains(&state, slot) {
                            flow::insert(&mut visible, slot);
                        }
                    }
                    cursor = scope.parent;
                }
                let mut available = empty.clone();
                budget.save(&mut available, &visible, context)?;
                debug_available = Arc::new(available);
                cached_scope = Some(scope);
            }
            if reachable {
                if let Some(instruction) = instruction {
                    let context = Context {
                        instruction: Some(offset),
                        span: Some(block.instruction_spans[offset]),
                        ..context
                    };
                    if cached_scope.is_some()
                        && let Instruction::StoreLocal { local, .. } = instruction
                        && !flow::contains(&state, function.temps.len() + local.index())
                    {
                        cached_scope = None;
                    }
                    flow::verify_instruction(function, instruction, &mut state, context)?;
                } else {
                    flow::verify_terminator(block, &state, context)?;
                }
            }
            let safepoint = instruction.map_or(SafepointKind::ControlFlow, |instruction| {
                let effects = instruction.effects();
                if effects.calls || effects.allocates || effects.touches_runtime {
                    SafepointKind::Runtime
                } else {
                    SafepointKind::Poll
                }
            });
            points.push(PointAnalysis {
                logical_offset: start + offset,
                live: empty.clone(),
                heap: None,
                debug_available: debug_available.clone(),
                safepoint,
                tuple_field: None,
            });
        }
        blocks.push(BlockAnalysis { reachable, points });
    }
    Ok(blocks)
}

fn live_entries(
    function: &MirFunction,
    control: ControlFlow,
    entries: &mut Matrix,
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<(), MirVerificationError> {
    let words = (function.temps.len() + function.locals.len()).div_ceil(64);
    let mut state = scratch_row(words, context)?;
    let mut queue: VecDeque<_> = control
        .order
        .into_iter()
        .rev()
        .map(|id| id.index())
        .collect();
    let mut queued = control.reachable;
    let mut visited = vec![false; queued.len()];
    while let Some(index) = queue.pop_front() {
        queued[index] = false;
        let repeat = mem::replace(&mut visited[index], true);
        live_at_terminator(
            function, index, entries, &mut state, context, budget, repeat,
        )?;
        for instruction in function.blocks[index].instructions.iter().rev() {
            transfer(
                function,
                instruction,
                |index, live| set(&mut state, index, live),
                context,
                repeat.then_some(&mut *budget),
            )?;
        }
        // Parameters are defined before the first point, not live into the predecessor.
        let parameters = &function.blocks[index].parameters;
        if repeat {
            budget.work(parameters.len() + words, context)?;
        }
        for parameter in parameters {
            remove(&mut state, parameter.temp.index());
        }
        if entries.update(index, &state) {
            for &predecessor in &control.predecessors[index] {
                if repeat {
                    budget.work(1, context)?;
                }
                if !mem::replace(&mut queued[predecessor], true) {
                    queue.push_back(predecessor);
                }
            }
        }
    }
    Ok(())
}

fn record_liveness(
    function: &MirFunction,
    blocks: &mut [BlockAnalysis],
    entries: Matrix,
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<(), MirVerificationError> {
    let words = (function.temps.len() + function.locals.len()).div_ceil(64);
    let mut heap = scratch_row(words, context)?;
    let mut state = scratch_row(words, context)?;
    for (index, temp) in function.temps.iter().enumerate() {
        if temp.ty == ValueType::HeapObject {
            flow::insert(&mut heap, index);
        }
    }
    for (index, local) in function.locals.iter().enumerate() {
        if local.ty == ValueType::HeapObject {
            flow::insert(&mut heap, function.temps.len() + index);
        }
    }
    let heap = if heap.iter().any(|&word| word != 0) {
        budget.retain(size_of_val(heap.as_slice()), context)?;
        Some(Arc::new(heap))
    } else {
        None
    };
    for (index, block) in blocks.iter_mut().enumerate() {
        if !block.reachable {
            continue;
        }
        if observe::enabled() {
            observe::count("mir.reachable_points", block.points.len());
        }
        live_at_terminator(
            function, index, &entries, &mut state, context, budget, false,
        )?;
        let (mut next, points) = block.points.split_last_mut().expect("terminator");
        next.heap.clone_from(&heap);
        budget.work(words, context)?;
        budget.save(&mut next.live, &state, context)?;
        for (instruction, point) in function.blocks[index].instructions.iter().zip(points).rev() {
            // Small live sets can follow the transfer directly. The dense
            // row remains authoritative across spills and block boundaries.
            let mut inline = point.live.copy_inline(&next.live);
            transfer(
                function,
                instruction,
                |index, live| {
                    set(&mut state, index, live);
                    inline = inline && point.live.update_inline(index, live);
                },
                context,
                None,
            )?;
            point.heap.clone_from(&heap);
            if inline {
                budget.work(1, context)?;
            } else {
                budget.work(words, context)?;
                budget.save(&mut point.live, &state, context)?;
            }
            next = point;
        }
    }
    Ok(())
}

fn live_at_terminator(
    function: &MirFunction,
    index: usize,
    entries: &Matrix,
    state: &mut [u64],
    context: Context<'_>,
    budget: &mut Budget,
    repeat: bool,
) -> Result<(), MirVerificationError> {
    // Only executable uses propagate backwards. Compact derives any additional
    // watch retention independently from the ranges it actually emits.
    context.check_cancel()?;
    if repeat {
        budget.work(state.len() + 1, context)?;
    }
    state.fill(0);
    let source = &function.blocks[index];
    let terminator = source.terminator.as_ref().expect("verified terminator");
    for (successor, arguments) in terminator
        .successors()
        .into_iter()
        .zip(&source.edge_arguments)
    {
        // A wide fan-out can multiply dense row merges even on the first visit.
        if repeat || source.edge_arguments.len() > 2 {
            budget.work(
                state.len() + if repeat { arguments.len() } else { 0 },
                context,
            )?;
        }
        for (word, &incoming) in state.iter_mut().zip(entries.row(successor.index())) {
            *word |= incoming;
        }
        // Passing an argument uses it at the end of this block, even if its
        // parameter is unused or another edge goes to the same target.
        for argument in arguments {
            flow::insert(state, argument.temp.index());
        }
    }
    if let Some(value) = terminator.input() {
        flow::insert(state, value.temp.index());
    }
    Ok(())
}

fn transfer(
    function: &MirFunction,
    instruction: &Instruction,
    mut update: impl FnMut(usize, bool),
    context: Context<'_>,
    revisit: Option<&mut Budget>,
) -> Result<(), MirVerificationError> {
    let inputs = instruction.inputs();
    if let Some(budget) = revisit {
        budget.work(inputs.len() + 1, context)?;
    } else {
        context.check_cancel()?;
    }
    if let Some(output) = instruction.output() {
        update(output.temp.index(), false);
    }
    if let Instruction::StoreLocal { local, .. } = instruction {
        update(function.temps.len() + local.index(), false);
    }
    for value in inputs {
        update(value.temp.index(), true);
    }
    if let Instruction::LoadLocal { local, .. } = instruction {
        update(function.temps.len() + local.index(), true);
    }

    Ok(())
}

fn set(state: &mut [u64], index: usize, live: bool) {
    if live {
        flow::insert(state, index);
    } else {
        remove(state, index);
    }
}

fn remove(state: &mut [u64], index: usize) {
    state[index / 64] &= !(1 << (index % 64));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ids::{LocalId, TempId},
        verify::MirVerificationErrorKind,
    };
    use kagari_base::cancellation::CancellationToken;

    #[test]
    fn snapshots_keep_temp_and_local_ids_distinct_across_word_boundaries() {
        let cancel = CancellationToken::default();
        let context = Context {
            function: None,
            block: None,
            instruction: None,
            span: None,
            cancel: &cancel,
        };
        let mut budget = Budget::default();
        let mut slots = SlotSet::empty(65, 64);
        for (words, expected_temps, expected_locals) in [
            ([0, 1, 1], &[64][..], &[63][..]),
            ([3, 7, 1], &[0, 1, 64][..], &[0, 1, 63][..]),
            ([0, 0, 0], &[][..], &[][..]),
        ] {
            budget.save(&mut slots, &words, context).unwrap();
            assert_eq!(
                slots.temps().map(TempId::index).collect::<Vec<_>>(),
                expected_temps
            );
            assert_eq!(
                slots.locals().map(LocalId::index).collect::<Vec<_>>(),
                expected_locals
            );
            for index in 0..=65 {
                assert_eq!(
                    slots.contains_temp(TempId::new(index)),
                    expected_temps.contains(&index)
                );
                assert_eq!(
                    slots.contains_local(LocalId::new(index)),
                    expected_locals.contains(&index)
                );
            }
        }
        let mut wide = SlotSet::empty(65_537, 2);
        let mut words = vec![0; 1025];
        words[1024] = 4;
        budget.save(&mut wide, &words, context).unwrap();
        assert_eq!(wide.temps().next(), None);
        assert_eq!(wide.locals().collect::<Vec<_>>(), [LocalId::new(1)]);
        // The second three-word snapshot costs as much in IDs as in words.
        assert_eq!(budget.retained_bytes, 3 * size_of::<u64>());

        // The fifth entry shares a word with the inline prefix. Keep its
        // lower neighbours exactly once, including the local beyond u16.
        words[0] = 0b111_0101;
        words[1023] = 1 << 63;
        words[1024] |= 3;
        budget.save(&mut wide, &words, context).unwrap();
        assert_eq!(
            wide.temps().map(TempId::index).collect::<Vec<_>>(),
            [0, 2, 4, 5, 6, 65_535, 65_536]
        );
        assert_eq!(
            wide.locals().map(LocalId::index).collect::<Vec<_>>(),
            [0, 1]
        );
        assert!(wide.contains_local(LocalId::new(1)));
        assert!(!wide.contains_temp(TempId::new(1)));
        assert_eq!(
            budget.retained_bytes,
            3 * size_of::<u64>() + 9 * size_of::<u32>()
        );
    }

    #[test]
    fn work_is_bounded_across_fixed_points_and_observes_cancellation() {
        let cancel = CancellationToken::default();
        let context = Context {
            function: None,
            block: None,
            instruction: None,
            span: None,
            cancel: &cancel,
        };
        let mut budget = Budget::default();
        budget.work(MAX_ANALYSIS_WORK - 1, context).unwrap();
        budget.work(1, context).unwrap();
        assert_eq!(
            budget.work(1, context).unwrap_err().kind,
            MirVerificationErrorKind::Limit {
                resource: "MIR analysis work",
                limit: MAX_ANALYSIS_WORK,
            }
        );
        cancel.cancel();
        assert_eq!(
            Budget::default().work(0, context).unwrap_err().kind,
            MirVerificationErrorKind::Cancelled
        );
    }
}
