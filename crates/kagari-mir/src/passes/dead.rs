//! Mark from observable operations and terminators, then sweep unused SSA definitions.
use crate::{
    function::{BasicBlock, MirFunction, MirModule},
    ids::{BlockId, TempId},
    instruction::{CallTarget, Instruction, MirValue, Terminator},
    passes::Work,
    verify::MirVerificationError,
};

use kagari_exec::effects::EffectSet;
use std::mem;

#[derive(Default)]
pub(super) struct RemovalPlan {
    /// Grouped by function and block, with descending indices within each block.
    pub(super) instructions: Vec<(usize, usize, usize)>,
    /// Indexed by original block ID within each edited function.
    pub(super) blocks: Vec<(usize, Vec<BlockEdit>)>,
    instructions_in_removed_blocks: usize,
}

impl RemovalPlan {
    /// Number of instructions deleted, including those in discarded blocks.
    pub(super) fn len(&self) -> usize {
        self.instructions.len() + self.instructions_in_removed_blocks
    }

    /// Parameter-only or empty-block deletions still require applying the plan.
    pub(super) fn is_empty(&self) -> bool {
        self.instructions.is_empty() && self.blocks.is_empty()
    }
}

pub(super) enum BlockEdit {
    Remove,
    Keep { dead_parameters: Vec<usize> },
}

/// Plan removals on the optimizer's private SSA before rebuilding the seal.
/// Earlier passes preserve block/slot indexing; only current reachability is needed.
pub(super) fn find(
    module: &MirModule,
    work: &mut Work<'_>,
) -> Result<RemovalPlan, MirVerificationError> {
    let mut removals = RemovalPlan::default();
    for (index, function) in module.functions.iter().enumerate() {
        let mut marker = Marker::new(function, work)?;
        marker.propagate(work)?;
        marker.collect_removals(index, &mut removals, work)?;
    }
    Ok(removals)
}

#[derive(Clone, Copy)]
enum Definition {
    Instruction(BlockId, usize),
    Parameter(BlockId, usize),
}

#[derive(Clone, Copy)]
struct Edge {
    source: BlockId,
    ordinal: usize,
}

enum Pending {
    Block(BlockId),
    Value(TempId),
}

struct Marker<'a> {
    function: &'a MirFunction,
    reachable: Vec<bool>,
    definitions: Vec<Option<Definition>>,
    incoming: Vec<Vec<Edge>>,
    retained: Vec<bool>,
    live: Vec<bool>,
    pending: Vec<Pending>,
}

impl<'a> Marker<'a> {
    fn new(function: &'a MirFunction, work: &mut Work<'_>) -> Result<Self, MirVerificationError> {
        let temps = function.temps.len();
        let blocks = function.blocks.len();
        work.charge(2 * temps)?;
        work.charge(3 * blocks)?;
        let mut reachable = vec![false; blocks];
        let mut pending = vec![function.entry];
        while let Some(block) = pending.pop() {
            work.charge(1)?;
            if !mem::replace(&mut reachable[block.index()], true) {
                pending.extend(terminator(&function.blocks[block.index()]).successors());
            }
        }
        let mut result = Self {
            function,
            reachable,
            definitions: vec![None; temps],
            incoming: vec![Vec::new(); blocks],
            retained: vec![false; blocks],
            live: vec![false; temps],
            pending: Vec::new(),
        };
        result.retain_block(function.entry);
        for (index, block) in function.blocks.iter().enumerate() {
            work.charge(1)?;
            let source = BlockId::new(index);
            for (position, parameter) in block.parameters.iter().enumerate() {
                work.charge(1)?;
                result.definitions[parameter.temp.index()] =
                    Some(Definition::Parameter(source, position));
            }
            for (position, instruction) in block.instructions.iter().enumerate() {
                work.charge(1)?;
                if let Some(dst) = instruction.output() {
                    result.definitions[dst.temp.index()] =
                        Some(Definition::Instruction(source, position));
                }
                if carries_update_evidence(instruction) {
                    result.retain_block(source);
                }
            }
            for (ordinal, target) in terminator(block).successors().into_iter().enumerate() {
                work.charge(1)?;
                result.incoming[target.index()].push(Edge { source, ordinal });
            }
        }
        Ok(result)
    }

    fn retain_block(&mut self, block: BlockId) {
        if !mem::replace(&mut self.retained[block.index()], true) {
            self.pending.push(Pending::Block(block));
        }
    }

    fn mark_value(&mut self, value: MirValue) {
        if !mem::replace(&mut self.live[value.temp.index()], true) {
            self.pending.push(Pending::Value(value.temp));
        }
    }

    fn propagate(&mut self, work: &mut Work<'_>) -> Result<(), MirVerificationError> {
        while let Some(pending) = self.pending.pop() {
            work.charge(1)?;
            match pending {
                Pending::Block(block) => self.visit_block(block, work)?,
                Pending::Value(value) => self.visit_definition(value, work)?,
            }
        }
        Ok(())
    }

    fn visit_block(
        &mut self,
        block: BlockId,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let function = self.function;
        let reachable = self.reachable[block.index()];
        let block = &function.blocks[block.index()];
        let term = terminator(block);
        if let Some(value) = term.input() {
            self.mark_value(value);
        }
        for (ordinal, target) in term.successors().into_iter().enumerate() {
            work.charge(1)?;
            self.retain_block(target);
            // If a parameter was marked before its source block was retained,
            // the newly retained edge still has to feed that parameter.
            for (&arg, param) in block.edge_arguments[ordinal]
                .iter()
                .zip(&function.blocks[target.index()].parameters)
            {
                work.charge(1)?;
                if self.live[param.temp.index()] {
                    self.mark_value(arg);
                }
            }
        }
        let mut next = block.terminator_span.zip(block.terminator_scope);
        for (position, instruction) in block.instructions.iter().enumerate().rev() {
            work.charge(1)?;
            let span = block.instruction_spans[position];
            let current = (span, block.instruction_scopes[position]);
            let observable = is_root(instruction) || instruction.output().is_none();
            let distinct_stop =
                reachable && function.debug.observes_statement(span) && next != Some(current);
            if observable || distinct_stop {
                // A later anchor cannot represent an earlier stop across a write,
                // call, or trap. At such a boundary only its own point is usable.
                next = Some(current);
                if let Some(dst) = instruction.output() {
                    self.mark_value(dst);
                } else {
                    self.mark_inputs(instruction, work)?;
                }
            }
        }
        Ok(())
    }

    fn visit_definition(
        &mut self,
        temp: TempId,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let function = self.function;
        match self.definitions[temp.index()] {
            Some(Definition::Instruction(block, position)) => {
                self.retain_block(block);
                self.mark_inputs(&function.blocks[block.index()].instructions[position], work)?;
            }
            Some(Definition::Parameter(block, position)) => {
                self.retain_block(block);
                // Both halves of a same-target branch are distinct incoming edges.
                for index in 0..self.incoming[block.index()].len() {
                    work.charge(1)?;
                    let Edge { source, ordinal } = self.incoming[block.index()][index];
                    if self.retained[source.index()] {
                        self.mark_value(
                            function.blocks[source.index()].edge_arguments[ordinal][position],
                        );
                    }
                }
            }
            // The verifier requires definitions on executable paths, but not in
            // pre-existing unreachable code. Do not manufacture a definition.
            None => {}
        }
        Ok(())
    }

    fn mark_inputs(
        &mut self,
        instruction: &Instruction,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let inputs = instruction.inputs();
        work.charge(inputs.len())?;
        for value in inputs {
            self.mark_value(value);
        }
        Ok(())
    }

    fn collect_removals(
        &self,
        function_index: usize,
        removals: &mut RemovalPlan,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let mut has_block_edits = false;
        work.charge(self.function.blocks.len())?;
        let mut edits = Vec::with_capacity(self.function.blocks.len());
        for (index, block) in self.function.blocks.iter().enumerate() {
            work.charge(1)?;
            if !self.retained[index] {
                has_block_edits = true;
                removals.instructions_in_removed_blocks += block.instructions.len();
                edits.push(BlockEdit::Remove);
                continue;
            }
            let mut dead_parameters = Vec::new();
            for (position, param) in block.parameters.iter().enumerate() {
                work.charge(1)?;
                if !self.live[param.temp.index()] {
                    dead_parameters.push(position);
                }
            }
            has_block_edits |= !dead_parameters.is_empty();
            edits.push(BlockEdit::Keep { dead_parameters });
            for (position, instruction) in block.instructions.iter().enumerate().rev() {
                work.charge(1)?;
                if let Some(dst) = instruction.output()
                    && !self.live[dst.temp.index()]
                {
                    debug_assert!(!is_root(instruction));
                    removals
                        .instructions
                        .push((function_index, index, position));
                }
            }
        }
        if has_block_edits {
            removals.blocks.push((function_index, edits));
        }
        Ok(())
    }
}

fn is_root(instruction: &Instruction) -> bool {
    // In particular, named-local stores (including debug-only values), calls,
    // allocations, and checked operations are never removed in retained blocks.
    instruction.effects() != EffectSet::default() || carries_update_evidence(instruction)
}

fn carries_update_evidence(instruction: &Instruction) -> bool {
    // Creation sites supply lexical ownership and capture types. The preserved
    // update edges also require an exact native import, which may exist only in
    // its call instruction. Retain these sites without editing the inventory.
    matches!(
        instruction,
        Instruction::MakeClosure { .. }
            | Instruction::MakeFuture { .. }
            | Instruction::Call {
                callee: CallTarget::Native(_),
                ..
            }
    )
}

fn terminator(block: &BasicBlock) -> &Terminator {
    block.terminator.as_ref().expect("sealed terminator")
}

#[cfg(test)]
mod tests;
