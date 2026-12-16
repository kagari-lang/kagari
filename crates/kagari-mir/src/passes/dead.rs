//! Mark from observable operations and terminators, then sweep unused SSA definitions.
use crate::{
    function::{BasicBlock, MirFunction, MirModule},
    ids::{BlockId, TempId},
    instruction::{CallTarget, Instruction, MirValue, Terminator},
    passes::{Work, copies},
    verify::MirVerificationError,
};

use kagari_exec::operations::{BinaryOp, UnaryOp};
use kagari_types::{integer::IntegerOp, scalar::BuiltinType, ty::TyKind};
use std::mem;

#[derive(Default)]
pub(super) struct RemovalPlan {
    /// Grouped by function and block, with descending indices within each block.
    pub(super) instructions: Vec<(usize, usize, usize)>,
    /// Indexed by original block ID within each edited function.
    pub(super) blocks: Vec<(usize, Vec<BlockEdit>)>,
    /// Flattened operands for functions with live aliases scheduled for deletion.
    pub(super) rewrites: Vec<(usize, Vec<MirValue>)>,
    pub(super) forwarded_moves: usize,
    instructions_in_removed_blocks: usize,
}

impl RemovalPlan {
    /// Before promotion, remove only complete unreachable regions. If a dead
    /// block owns update evidence, the final mark must trace its operands and
    /// successors. Promotion cannot invent arguments for those incoming edges.
    pub(super) fn after_fold(
        &mut self,
        index: usize,
        function: &MirFunction,
        executable: &[bool],
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        debug_assert_eq!(executable.len(), function.blocks.len());
        let mut removed = 0;
        let mut instructions = 0;
        work.charge(executable.len())?;
        let mut edits = Vec::with_capacity(executable.len());
        for (id, block) in function.blocks.iter().enumerate() {
            work.charge(1)?;
            if executable[id] {
                // An unresolved SCCP condition does not prove either successor dead.
                for target in terminator(block).successors() {
                    work.charge(1)?;
                    if !executable[target.index()] {
                        #[cfg(debug_assertions)]
                        work.decision(function, format_args!(
                            "stage=constants rule=prune outcome=missed reason=live_edge block={id} target={}", target.index()
                        ));
                        return Ok(());
                    }
                }
                edits.push(BlockEdit::Keep {
                    dead_parameters: Vec::new(),
                });
            } else {
                for op in &block.instructions {
                    work.charge(1)?;
                    if carries_update_evidence(op) {
                        #[cfg(debug_assertions)]
                        work.decision(function, format_args!(
                            "stage=constants rule=prune outcome=missed reason=update_evidence block={id}"
                        ));
                        return Ok(());
                    }
                }
                edits.push(BlockEdit::Remove);
                removed += 1;
                instructions += block.instructions.len();
            }
        }
        if removed != 0 {
            #[cfg(debug_assertions)]
            work.decision(function, format_args!(
                "stage=constants rule=prune outcome=applied reason=unreachable blocks={removed} instructions={instructions}"
            ));
            self.blocks.push((index, edits));
            self.instructions_in_removed_blocks += instructions;
        }
        Ok(())
    }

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
/// Use current block indices after folding and CFG simplification.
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum JoinVisit {
    Mark,
    Retry,
}

struct Marker<'a> {
    function: &'a MirFunction,
    reachable: Vec<bool>,
    definitions: Vec<Option<Definition>>,
    incoming: Vec<Vec<Edge>>,
    retained: Vec<bool>,
    live: Vec<bool>,
    aliases: Vec<MirValue>,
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
            aliases: Vec::new(),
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
            let observable = is_root(instruction, function, work) || instruction.output().is_none();
            let distinct_stop = !work.release
                && reachable
                && function.debug.observes_statement(span)
                && next != Some(current);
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
                let instruction = &function.blocks[block.index()].instructions[position];
                self.mark_inputs(instruction, work)?;
                if work.release
                    && self.reachable[block.index()]
                    && let Instruction::Move { src, .. } = instruction
                {
                    self.forward(temp, *src, work)?;
                }
            }
            Some(Definition::Parameter(block, position)) => {
                self.retain_block(block);
                self.visit_join(block, position, JoinVisit::Mark, work)?;
            }
            // The verifier requires definitions on executable paths, but not in
            // pre-existing unreachable code. Do not manufacture a definition.
            None => {}
        }
        Ok(())
    }

    fn forward(
        &mut self,
        temp: TempId,
        source: MirValue,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        if self.aliases.is_empty() {
            work.charge(self.function.temps.len())?;
            self.aliases = copies::identities(self.function);
        }
        self.aliases[temp.index()] = source;
        Ok(())
    }

    fn visit_join(
        &mut self,
        block: BlockId,
        position: usize,
        visit: JoinVisit,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let temp = self.function.blocks[block.index()].parameters[position].temp;
        let mut agrees =
            work.release && self.reachable[block.index()] && block != self.function.entry;
        let mut unique = None;
        for index in 0..self.incoming[block.index()].len() {
            work.charge(1)?;
            let Edge { source, ordinal } = self.incoming[block.index()][index];
            let mut arg = self.function.blocks[source.index()].edge_arguments[ordinal][position];
            if visit == JoinVisit::Mark {
                if self.retained[source.index()] {
                    self.mark_value(arg);
                }
            } else {
                arg = copies::resolve(&mut self.aliases, arg, work)?;
            }
            // Test both arms even for the same target, including not-yet-retained
            // predecessors. A self edge supplies no new value; the first entry
            // must supply a dominating, type-checked non-self definition.
            if agrees && arg.temp != temp {
                agrees = *unique.get_or_insert(arg) == arg;
                if !agrees && visit == JoinVisit::Retry {
                    break;
                }
            }
        }
        if agrees && let Some(source) = unique {
            self.forward(temp, source, work)?;
        }
        Ok(())
    }

    fn needed(&self, temp: TempId) -> bool {
        self.live[temp.index()]
            && (self.aliases.is_empty() || self.aliases[temp.index()].temp == temp)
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
        mut self,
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
                // At most one retry, only after a live substitution in this function.
                // A forwarded load on one edge can now agree with the other arm.
                if !self.aliases.is_empty() && self.reachable[index] && self.needed(param.temp) {
                    self.visit_join(BlockId::new(index), position, JoinVisit::Retry, work)?;
                }
                if !self.needed(param.temp) {
                    dead_parameters.push(position);
                }
            }
            has_block_edits |= !dead_parameters.is_empty();
            edits.push(BlockEdit::Keep { dead_parameters });
            for (position, instruction) in block.instructions.iter().enumerate().rev() {
                work.charge(1)?;
                if let Some(dst) = instruction.output()
                    && !self.needed(dst.temp)
                {
                    debug_assert!(!is_root(instruction, self.function, work));
                    if self.live[dst.temp.index()] {
                        debug_assert!(matches!(instruction, Instruction::Move { .. }));
                        removals.forwarded_moves += 1;
                    }
                    removals
                        .instructions
                        .push((function_index, index, position));
                }
            }
        }
        if has_block_edits {
            removals.blocks.push((function_index, edits));
        }
        if !self.aliases.is_empty() {
            copies::flatten(&mut self.aliases, work)?;
            removals.rewrites.push((function_index, self.aliases));
        }
        Ok(())
    }
}

fn is_root(instruction: &Instruction, function: &MirFunction, work: &Work<'_>) -> bool {
    // A verified frame read copies an initialized slot, without dereferencing
    // a cell or invoking the host. Its read effect constrains motion, not DCE.
    if work.release
        && (matches!(instruction, Instruction::LoadLocal { .. })
            || (!work.overflow.is_checked() && total_when_wrapping(instruction, function)))
    {
        return false;
    }
    !instruction.legality().delete_if_unused || carries_update_evidence(instruction)
}

// Verification binds each operand to the exact result domain. A wrapping
// operation on canonical full-width integers has no remaining trap. Keep
// instructions with independent domain checks, including narrow carriers.
// This proof authorizes deletion only. It cannot move an operation or
// change the conservative effects used for verification and forwarding.
fn total_when_wrapping(instruction: &Instruction, function: &MirFunction) -> bool {
    let dst = match *instruction {
        Instruction::Unary {
            dst,
            op: UnaryOp::Neg,
            ..
        }
        | Instruction::Binary {
            dst,
            op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
            ..
        } => dst,
        Instruction::Numeric { dst, operation, .. }
        | Instruction::Binary {
            dst,
            op: BinaryOp::Numeric(operation),
            ..
        } if matches!(
            operation.op,
            IntegerOp::Add | IntegerOp::Sub | IntegerOp::Mul
        ) =>
        {
            dst
        }
        _ => return false,
    };
    matches!(
        function
            .semantic
            .registers
            .get(&dst.temp.index())
            .map(|ty| ty.kind()),
        Some(TyKind::Builtin(
            BuiltinType::I32 | BuiltinType::I64 | BuiltinType::U64
        ))
    )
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
