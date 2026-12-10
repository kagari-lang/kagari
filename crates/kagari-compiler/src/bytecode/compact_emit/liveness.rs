use crate::bytecode::compact_emit::{
    EmitError, check_cancel,
    fusion::{Fusions, Selected},
};
use kagari_base::cancellation::CancellationToken;
use kagari_mir::{
    analysis::FunctionAnalysis,
    function::MirFunction,
    ids::{BlockId, TempId},
};

pub(super) struct Interval {
    pub(super) temp: TempId,
    pub(super) start: usize,
    pub(super) end: usize,
}

/// One conservative, inclusive interval per emitted SSA value. Block boundaries
/// extend lexical def/use positions with verified CFG liveness, including loop
/// backedges. There is no second fixed point or per-point bitset: boundary scans
/// visit at most twice the dense width per block, already bounded by the sealed
/// MIR analysis budget, and the added working set is linear in the temp count.
pub(super) fn intervals(
    function: &MirFunction,
    analysis: &FunctionAnalysis,
    fusions: &Fusions,
    cancel: &CancellationToken,
) -> Result<Vec<Interval>, EmitError> {
    let mut ranges = vec![None; function.temps.len()];
    let mut touch = |temp: TempId, point: usize| {
        let (start, end) = ranges[temp.index()].get_or_insert((point, point));
        *start = (*start).min(point);
        *end = (*end).max(point);
    };
    for (index, block) in function.emission_order() {
        check_cancel(cancel)?;
        if fusions.skips(index) {
            continue;
        }
        let facts = analysis.block(BlockId::new(index)).expect("sealed block");
        let head = facts.start_offset();
        let tail = facts.terminator();
        let end = tail.logical_offset();
        // Include even unused parameters: every edge must be able to write all
        // its destinations at once without overwriting live-through values.
        for parameter in &block.parameters {
            check_cancel(cancel)?;
            touch(parameter.temp, head);
        }
        if facts.reachable() {
            let entry = facts.instruction(0).unwrap_or(tail);
            for point in [entry, tail] {
                for temp in point.live().temps() {
                    check_cancel(cancel)?;
                    touch(temp, point.logical_offset());
                }
            }
        }
        // Explicit operands also cover unreachable code, whose verified
        // liveness is empty but which is still emitted and structurally checked.
        for (i, instruction) in fusions.instructions(index, block) {
            check_cancel(cancel)?;
            let point = head + i;
            match instruction {
                Selected::Mir(instruction) => {
                    for value in instruction.inputs().into_iter().chain(instruction.output()) {
                        check_cancel(cancel)?;
                        touch(value.temp, point);
                    }
                }
                Selected::Concat(concat) => {
                    for value in concat
                        .fragments
                        .iter()
                        .copied()
                        .chain([concat.array, concat.dst])
                    {
                        check_cancel(cancel)?;
                        touch(value.temp, point);
                    }
                }
                Selected::Immediate(immediate) => {
                    touch(immediate.lhs.temp, point);
                    touch(immediate.dst.temp, point);
                }
            }
        }
        let inputs = fusions.tail(index).map_or_else(
            || {
                [
                    block
                        .terminator
                        .as_ref()
                        .expect("sealed terminator")
                        .input(),
                    None,
                ]
            },
            |tail| tail.inputs(),
        );
        for value in inputs
            .into_iter()
            .flatten()
            .chain(block.edge_arguments.iter().flatten().copied())
        {
            check_cancel(cancel)?;
            touch(value.temp, end);
        }
    }

    let mut intervals = Vec::new();
    for (index, range) in ranges.into_iter().enumerate() {
        check_cancel(cancel)?;
        if let Some((start, end)) = range {
            intervals.push(Interval {
                temp: TempId::new(index),
                start,
                end,
            });
        }
    }
    intervals.sort_unstable_by_key(|interval| (interval.start, interval.temp.index()));
    Ok(intervals)
}
