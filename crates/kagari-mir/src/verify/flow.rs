use std::{collections::VecDeque, mem};

use crate::{
    function::{BasicBlock, MirFunction, dominance::reverse_postorder},
    ids::BlockId,
    instruction::Instruction,
    verify::{
        Context, MirVerificationError, MirVerificationErrorKind as Error,
        analysis::{Budget, scratch_row, try_capacity},
    },
};

pub(super) struct ControlFlow {
    pub reachable: Vec<bool>,
    pub predecessors: Vec<Vec<usize>>,
    pub order: Vec<BlockId>,
}

// Bound the verifier's quadratic block/value state rather than allocating an
// unbounded matrix for malicious or accidentally enormous IR.
const MAX_FLOW_BYTES: usize = 64 * 1024 * 1024;

pub(super) struct Matrix {
    values: Vec<u64>,
    words: usize,
}

impl Matrix {
    fn new(
        blocks: usize,
        words: usize,
        context: Context<'_>,
    ) -> Result<Self, MirVerificationError> {
        let len = blocks.saturating_mul(words);
        context.limit(
            len.saturating_mul(size_of::<u64>()),
            MAX_FLOW_BYTES,
            "MIR dataflow matrix bytes",
        )?;
        let mut values = try_capacity(len, context)?;
        values.resize(len, u64::MAX);
        Ok(Self { values, words })
    }

    pub(super) fn row(&self, index: usize) -> &[u64] {
        let offset = index * self.words;
        &self.values[offset..offset + self.words]
    }

    pub(super) fn clear(&mut self) {
        self.values.fill(0);
    }

    pub(super) fn update(&mut self, index: usize, incoming: &[u64]) -> bool {
        let offset = index * self.words;
        let row = &mut self.values[offset..offset + self.words];
        if row == incoming {
            return false;
        }
        row.copy_from_slice(incoming);
        true
    }
}

pub(super) struct Initialization {
    pub control: ControlFlow,
    outputs: Matrix,
}

impl Initialization {
    pub(super) fn finish(self) -> (ControlFlow, Matrix) {
        (self.control, self.outputs)
    }

    pub(super) fn entry(&self, function: &MirFunction, index: usize, state: &mut [u64]) {
        if index == function.entry.index() {
            state.fill(0);
            for param in &function.params {
                insert(state, function.temps.len() + param.local.index());
            }
        } else {
            state.fill(u64::MAX);
            for &predecessor in &self.control.predecessors[index] {
                for (word, out) in state.iter_mut().zip(self.outputs.row(predecessor)) {
                    *word &= out;
                }
            }
        }
        for parameter in &function.blocks[index].parameters {
            insert(state, parameter.temp.index());
        }
    }

    pub(super) fn entry_work(&self, function: &MirFunction, index: usize) -> usize {
        let block = &function.blocks[index];
        if index == function.entry.index() {
            self.outputs.words + block.parameters.len() + function.params.len()
        } else {
            self.outputs
                .words
                .saturating_mul(self.control.predecessors[index].len() + 1)
                .saturating_add(block.parameters.len())
        }
    }
}

pub(super) fn initialize(
    function: &MirFunction,
    context: Context<'_>,
    budget: &mut Budget,
) -> Result<Initialization, MirVerificationError> {
    let words = (function.temps.len() + function.locals.len()).div_ceil(64);
    let outputs = Matrix::new(function.blocks.len(), words, context)?;
    let order = reverse_postorder(function.entry, &function.blocks, &mut || {
        context.check_cancel()
    })?;
    let mut reachable = vec![false; function.blocks.len()];
    let mut predecessors = vec![Vec::new(); function.blocks.len()];
    for &id in &order {
        context.check_cancel()?;
        reachable[id.index()] = true;
        for target in function.blocks[id.index()]
            .terminator
            .as_ref()
            .expect("checked terminator")
            .successors()
        {
            predecessors[target.index()].push(id.index());
        }
    }
    let mut queue: VecDeque<_> = order.iter().map(|id| id.index()).collect();
    let mut queued = reachable.clone();
    let mut initialized = Initialization {
        control: ControlFlow {
            reachable,
            predecessors,
            order,
        },
        outputs,
    };
    let mut state = scratch_row(words, context)?;
    let mut visited = vec![false; function.blocks.len()];
    while let Some(index) = queue.pop_front() {
        queued[index] = false;
        context.check_cancel()?;
        if mem::replace(&mut visited[index], true) {
            budget.work(
                initialized
                    .entry_work(function, index)
                    .saturating_add(words)
                    .saturating_add(function.blocks[index].instructions.len()),
                context,
            )?;
        }
        initialized.entry(function, index, &mut state);
        for instruction in &function.blocks[index].instructions {
            context.check_cancel()?;
            define(function, instruction, &mut state);
        }
        if initialized.outputs.update(index, &state) {
            for target in function.blocks[index]
                .terminator
                .as_ref()
                .expect("checked terminator")
                .successors()
            {
                if !mem::replace(&mut queued[target.index()], true) {
                    queue.push_back(target.index());
                }
            }
        }
    }
    Ok(initialized)
}

pub(super) fn verify_instruction(
    function: &MirFunction,
    instruction: &Instruction,
    state: &mut [u64],
    context: Context<'_>,
) -> Result<(), MirVerificationError> {
    for value in instruction.inputs() {
        if !contains(state, value.temp.index()) {
            return Err(context.error(Error::UninitializedTemp(value.temp)));
        }
    }
    if let Instruction::LoadLocal { local, .. } = instruction
        && !contains(state, function.temps.len() + local.index())
    {
        return Err(context.error(Error::UninitializedLocal(*local)));
    }
    define(function, instruction, state);
    Ok(())
}

pub(super) fn verify_terminator(
    block: &BasicBlock,
    state: &[u64],
    context: Context<'_>,
) -> Result<(), MirVerificationError> {
    let context = Context {
        span: block.terminator_span,
        ..context
    };
    let terminator = block.terminator.as_ref().expect("checked terminator");
    for value in terminator
        .input()
        .iter()
        .chain(block.edge_arguments.iter().flatten())
    {
        context.check_cancel()?;
        if !contains(state, value.temp.index()) {
            return Err(context.error(Error::UninitializedTemp(value.temp)));
        }
    }
    Ok(())
}

fn define(function: &MirFunction, instruction: &Instruction, state: &mut [u64]) {
    if let Some(dst) = instruction.output() {
        insert(state, dst.temp.index());
    }
    if let Instruction::StoreLocal { local, .. } = instruction {
        insert(state, function.temps.len() + local.index());
    }
}

pub(super) fn insert(state: &mut [u64], index: usize) {
    state[index / 64] |= 1 << (index % 64);
}

pub(super) fn contains(state: &[u64], index: usize) -> bool {
    state[index / 64] & (1 << (index % 64)) != 0
}
