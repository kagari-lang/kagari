use std::{collections::VecDeque, mem};

use kagari_exec::abi::representation::ValueType;

use crate::{
    analysis::{BlockAnalysis, FunctionAnalysis, PointAnalysis, SafepointKind, SlotSet},
    function::MirFunction,
    instruction::Instruction,
    verify::{
        Context, MirVerificationError,
        flow::{self, Initialization},
    },
};

const MAX_ANALYSIS_BYTES: usize = 64 * 1024 * 1024;
const MAX_ANALYSIS_WORK: usize = 100_000_000;

/// One budget for the entire verification request, including all program modules
/// and their forward and backward fixed points.
/// Account for retained facts and scratch matrices before allocating them.
#[derive(Default)]
pub(super) struct Budget {
    bytes: usize,
    work: usize,
}

impl Budget {
    pub(super) fn scratch(
        &self,
        bytes: usize,
        context: Context<'_>,
    ) -> Result<(), MirVerificationError> {
        context.limit(
            self.bytes.saturating_add(bytes),
            MAX_ANALYSIS_BYTES,
            "MIR analysis state bytes",
        )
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

pub(super) fn reserve(
    function: &MirFunction,
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<(), MirVerificationError> {
    let words = (function.temps.len() + function.locals.len()).div_ceil(64);
    let points = function.blocks.iter().fold(0usize, |count, block| {
        count
            .saturating_add(block.instructions.len())
            .saturating_add(1)
    });
    // Reserve the dense worst case regardless of the observed population.
    let point_bytes = mem::size_of::<PointAnalysis>().saturating_add(words.saturating_mul(24));
    let block_bytes = mem::size_of::<BlockAnalysis>()
        .saturating_add(words.saturating_mul(24))
        .saturating_add(256); // queues, reachability, predecessor capacity and vector headers
    budget.bytes = budget
        .bytes
        .saturating_add(mem::size_of::<FunctionAnalysis>().saturating_mul(2))
        .saturating_add(points.saturating_mul(point_bytes))
        .saturating_add(function.blocks.len().saturating_mul(block_bytes))
        .saturating_add(words.saturating_mul(48)); // function-wide scratch bitsets
    context.limit(budget.bytes, MAX_ANALYSIS_BYTES, "MIR analysis state bytes")
}

pub(super) fn build(
    function: &MirFunction,
    initialized: Initialization,
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<FunctionAnalysis, MirVerificationError> {
    let mut blocks = debug_points(function, &initialized, context, budget)?;
    let mut logical_offset = 0;
    for (index, _) in function.emission_order() {
        for point in &mut blocks[index].points {
            budget.work(1, context)?;
            point.logical_offset = logical_offset;
            logical_offset += 1;
        }
    }
    let entries = live_entries(function, &initialized, context, budget)?;
    record_liveness(function, &mut blocks, &entries, context, budget)?;
    Ok(FunctionAnalysis { blocks })
}

fn debug_points(
    function: &MirFunction,
    initialized: &Initialization,
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<Vec<BlockAnalysis>, MirVerificationError> {
    let words = (function.temps.len() + function.locals.len()).div_ceil(64);
    let empty = SlotSet::empty(function.temps.len(), function.locals.len());
    let mut visible = vec![0; words];
    let mut blocks = Vec::with_capacity(function.blocks.len());
    for (index, block) in function.blocks.iter().enumerate() {
        let mut state = initialized.entries[index].clone();
        let mut points = Vec::with_capacity(block.instructions.len() + 1);
        for (offset, &scope) in block
            .instruction_scopes
            .iter()
            .chain(block.terminator_scope.iter())
            .enumerate()
        {
            budget.work(words + 1, context)?;
            let mut debug_available = empty.clone();
            if initialized.reachable[index] {
                visible.fill(0);
                budget.work(function.params.len(), context)?;
                for param in &function.params {
                    flow::insert(&mut visible, function.temps.len() + param.local.index());
                }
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
                debug_available.save(&visible);
            }
            let safepoint =
                block
                    .instructions
                    .get(offset)
                    .map_or(SafepointKind::ControlFlow, |instruction| {
                        let effects = instruction.effects();
                        if effects.calls || effects.allocates || effects.touches_runtime {
                            SafepointKind::Runtime
                        } else {
                            SafepointKind::Poll
                        }
                    });
            points.push(PointAnalysis {
                logical_offset: 0,

                live: empty.clone(),
                roots: empty.clone(),
                debug_available,
                safepoint,
                tuple_field: None,
            });
            if let Some(instruction) = block.instructions.get(offset) {
                flow::define(function, instruction, &mut state);
            }
        }
        blocks.push(BlockAnalysis {
            reachable: initialized.reachable[index],
            points,
        });
    }
    Ok(blocks)
}

fn live_entries(
    function: &MirFunction,
    initialized: &Initialization,
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<Vec<Vec<u64>>, MirVerificationError> {
    let words = (function.temps.len() + function.locals.len()).div_ceil(64);
    let mut entries = vec![vec![0; words]; function.blocks.len()];
    let mut queue: VecDeque<_> = (0..function.blocks.len())
        .filter(|&index| initialized.reachable[index])
        .collect();
    let mut queued = initialized.reachable.clone();
    while let Some(index) = queue.pop_front() {
        queued[index] = false;
        let mut state = live_at_terminator(function, index, &entries, context, budget)?;
        for instruction in function.blocks[index].instructions.iter().rev() {
            transfer(function, instruction, &mut state, context, budget)?;
        }
        // Parameters are defined before the first point, not live into the predecessor.
        let parameters = &function.blocks[index].parameters;
        budget.work(parameters.len(), context)?;
        for parameter in parameters {
            remove(&mut state, parameter.temp.index());
        }
        if state != entries[index] {
            entries[index] = state;
            for &predecessor in &initialized.predecessors[index] {
                if !mem::replace(&mut queued[predecessor], true) {
                    queue.push_back(predecessor);
                }
            }
        }
    }
    Ok(entries)
}

fn record_liveness(
    function: &MirFunction,
    blocks: &mut [BlockAnalysis],
    entries: &[Vec<u64>],
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<(), MirVerificationError> {
    let words = (function.temps.len() + function.locals.len()).div_ceil(64);
    let mut heap = vec![0; words];
    let mut roots = vec![0; words];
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
    for (index, block) in blocks.iter_mut().enumerate() {
        if !block.reachable {
            continue;
        }
        let mut state = live_at_terminator(function, index, entries, context, budget)?;
        save(
            block.points.last_mut().expect("terminator"),
            &state,
            &heap,
            &mut roots,
        );
        for (instruction, point) in function.blocks[index]
            .instructions
            .iter()
            .zip(&mut block.points)
            .rev()
        {
            transfer(function, instruction, &mut state, context, budget)?;
            save(point, &state, &heap, &mut roots);
        }
    }
    Ok(())
}

fn live_at_terminator(
    function: &MirFunction,
    index: usize,
    entries: &[Vec<u64>],
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<Vec<u64>, MirVerificationError> {
    // Only executable uses propagate backwards. Compact derives any additional
    // watch retention independently from the ranges it actually emits.
    let mut state = vec![0; entries[index].len()];
    let source = &function.blocks[index];
    let terminator = source.terminator.as_ref().expect("verified terminator");
    budget.work(state.len().saturating_mul(3).saturating_add(1), context)?;
    for (successor, arguments) in terminator
        .successors()
        .into_iter()
        .zip(&source.edge_arguments)
    {
        for (word, &incoming) in state.iter_mut().zip(&entries[successor.index()]) {
            *word |= incoming;
        }
        // Passing an argument uses it at the end of this block, even if its
        // parameter is unused or another edge goes to the same target.
        budget.work(arguments.len(), context)?;
        for argument in arguments {
            flow::insert(&mut state, argument.temp.index());
        }
    }
    if let Some(value) = terminator.input() {
        flow::insert(&mut state, value.temp.index());
    }
    Ok(state)
}

fn transfer(
    function: &MirFunction,
    instruction: &Instruction,
    state: &mut [u64],
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<(), MirVerificationError> {
    let inputs = instruction.inputs();
    budget.work(
        state.len().saturating_add(inputs.len()).saturating_add(1),
        context,
    )?;
    if let Some(output) = instruction.output() {
        remove(state, output.temp.index());
    }
    if let Instruction::StoreLocal { local, .. } = instruction {
        remove(state, function.temps.len() + local.index());
    }
    for value in inputs {
        flow::insert(state, value.temp.index());
    }
    if let Instruction::LoadLocal { local, .. } = instruction {
        flow::insert(state, function.temps.len() + local.index());
    }

    Ok(())
}

fn remove(state: &mut [u64], index: usize) {
    state[index / 64] &= !(1 << (index % 64));
}

fn save(point: &mut PointAnalysis, state: &[u64], heap: &[u64], roots: &mut [u64]) {
    point.live.save(state);
    for ((root, &live), &heap) in roots.iter_mut().zip(state).zip(heap) {
        *root = live & heap;
    }
    point.roots.save(roots);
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
        let mut slots = SlotSet::empty(65, 64);
        for (words, expected_temps, expected_locals) in [
            ([0, 1, 1], &[64][..], &[63][..]),
            ([3, 7, 1], &[0, 1, 64][..], &[0, 1, 63][..]),
            ([0, 0, 0], &[][..], &[][..]),
        ] {
            slots.save(&words);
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
        let mut wide = SlotSet::empty(65535, 2);
        let mut words = vec![0; 1025];
        words[1024] = 1;
        wide.save(&words);
        assert_eq!(wide.temps().next(), None);
        assert_eq!(wide.locals().collect::<Vec<_>>(), [LocalId::new(1)]);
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
