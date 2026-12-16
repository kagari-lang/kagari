use crate::bytecode::compact_emit::{
    EmitError, check_cancel,
    fusion::{Fusions, LoopOperand, Selected, TailKind},
};
use kagari_base::cancellation::CancellationToken;
use kagari_mir::{
    analysis::FunctionAnalysis,
    function::MirFunction,
    ids::{BlockId, LocalId, TempId},
    instruction::Instruction,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Location {
    Local(LocalId),
    Temp(TempId),
}

pub(super) struct Interval {
    pub(super) location: Location,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) emitted: bool,
}

impl Interval {
    fn empty(location: Location) -> Self {
        Self {
            location,
            start: usize::MAX,
            end: 0,
            emitted: false,
        }
    }

    fn extend(&mut self, point: usize) {
        self.start = self.start.min(point);
        self.end = self.end.max(point);
    }

    fn touch(&mut self, point: usize) {
        self.emitted = true;
        self.extend(point);
    }
}

/// Inclusive ranges in emission order. Boundary liveness covers loop backedges
/// without a second fixed point or a per-instruction scan of the dense sets.
/// Keep dense locals then temps until the allocator merges aliases and sorts.
pub(super) fn intervals(
    function: &MirFunction,
    analysis: &FunctionAnalysis,
    fusions: &Fusions,
    cancel: &CancellationToken,
) -> Result<Vec<Interval>, EmitError> {
    let mut ranges = Vec::with_capacity(function.locals.len() + function.temps.len());
    for index in 0..function.locals.len() {
        check_cancel(cancel)?;
        ranges.push(Interval::empty(Location::Local(LocalId::new(index))));
    }
    for index in 0..function.temps.len() {
        check_cancel(cancel)?;
        ranges.push(Interval::empty(Location::Temp(TempId::new(index))));
    }
    let (locals, temps) = ranges.split_at_mut(function.locals.len());
    let mut cursor = 0;
    for (index, block) in fusions.layout.blocks(function) {
        check_cancel(cancel)?;
        if fusions.skips(index) {
            continue;
        }
        let facts = analysis.block(BlockId::new(index)).expect("sealed block");
        // Edge copies define the parameters together, before the first
        // operation. Let them claim expired incoming slots before that
        // operation's result competes for the same coordinates.
        let boundary = cursor;
        let head = boundary + 1;
        let tail = facts.terminator();
        let end = head + block.instructions.len();
        cursor = end + 1;
        // Include even unused parameters: every edge must be able to write all
        // its destinations at once without overwriting live-through values.
        for parameter in &block.parameters {
            check_cancel(cancel)?;
            temps[parameter.temp.index()].touch(2 * boundary);
        }
        if facts.reachable() {
            let entry = facts.instruction(0).unwrap_or(tail);

            for (point, position) in [(entry, boundary), (tail, end)] {
                for temp in point.live().temps() {
                    check_cancel(cancel)?;
                    temps[temp.index()].extend(2 * position);
                }
                for local in point.live().locals() {
                    check_cancel(cancel)?;
                    locals[local.index()].extend(2 * position);
                }
            }
        }
        // Explicit operands also cover unreachable code, whose verified
        // liveness is empty but which is still emitted and structurally checked.
        for (i, instruction) in fusions.instructions(index, block) {
            check_cancel(cancel)?;
            let point = 2 * (head + i);
            match instruction {
                Selected::Mir(instruction) => {
                    if let Instruction::LoadLocal { local, .. }
                    | Instruction::StoreLocal { local, .. } = instruction
                    {
                        locals[local.index()].touch(point);
                    }
                    for value in instruction.inputs() {
                        check_cancel(cancel)?;
                        temps[value.temp.index()].touch(point);
                    }
                    if let Some(dst) = instruction.output() {
                        // Only single arithmetic operations consume all inputs
                        // before committing the result. Keep expansions, calls
                        // and suspension points inclusive of both sides.
                        let late = matches!(
                            instruction,
                            Instruction::Binary { .. }
                                | Instruction::Numeric { .. }
                                | Instruction::Unary { .. }
                                | Instruction::Convert { .. }
                        );
                        temps[dst.temp.index()].touch(point + usize::from(late));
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
                        temps[value.temp.index()].touch(point);
                    }
                }
                Selected::Immediate(immediate) => {
                    temps[immediate.lhs.temp.index()].touch(point);
                    temps[immediate.dst.temp.index()].touch(point + 1);
                }
            }
        }
        if let Some(TailKind::Loop { index, limit, .. }) =
            fusions.tail(index).map(|tail| &tail.kind)
        {
            for operand in [index, limit] {
                if let LoopOperand::Local(local) = operand {
                    locals[local.index()].touch(2 * end);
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
            temps[value.temp.index()].touch(2 * end);
        }
    }

    Ok(ranges)
}
