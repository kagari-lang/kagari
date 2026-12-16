//! Hoist scalar literals and guaranteed stable reads out of natural loops.
use super::{Work, memory::Layouts};
use crate::{
    function::{BasicBlock, MirFunction},
    ids::BlockId,
    instruction::{Constant, Instruction, Terminator},
    verify::MirVerificationError,
};
use kagari_base::span::Span;
use std::{collections::HashSet, mem};

#[cfg(test)]
mod tests;

/// Edit previously verified SSA. The caller must discard it on error and
/// reverify it before consuming any execution, liveness or debug facts.
pub(super) fn apply(
    functions: &mut [MirFunction],
    layouts: &Layouts<'_>,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    work.charge(0)?;
    for function in functions {
        hoist(function, layouts, work)?;
    }
    Ok(())
}

fn hoist(
    function: &mut MirFunction,
    layouts: &Layouts<'_>,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let search = LoopSearch::new(function, work)?;
    if search.candidates.is_empty() {
        return Ok(());
    }
    work.charge(2 * function.blocks.len())?;
    let mut predecessors = vec![Vec::new(); function.blocks.len()];
    for (source, block) in function.blocks.iter().enumerate() {
        work.charge(1)?;
        for target in terminator(block).successors() {
            work.charge(1)?;
            predecessors[target.index()].push(source);
        }
    }
    let entry = function.entry.index();
    let mut members = LoopMembers {
        marked_by: vec![usize::MAX; function.blocks.len()],
        blocks: Vec::new(),
    };
    for &(header, preheader) in &search.candidates {
        work.charge(1)?;
        let destination = &function.blocks[preheader];
        // Literal speculation across a guard should not extend a
        // literal's lifetime over a nested loop. Guaranteed reads stay
        // on the taken edge and need no speculation.
        let literals = match terminator(destination) {
            Terminator::Jump(target) if target.index() == header => true,
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } if work.release && then_block != else_block => {
                predecessors[header].len() == 2 && predecessors[header].contains(&header)
            }
            _ => continue,
        };
        // The emitter takes the function-entry point's span from the first op.
        if preheader == entry
            && destination.instructions.is_empty()
            && destination.terminator_span.unwrap_or_default() != Span::default()
        {
            continue;
        }
        let scope = destination.terminator_scope.expect("verified scope");
        if !members.collect(
            header,
            preheader,
            entry,
            &search.states,
            &predecessors,
            work,
        )? {
            continue;
        }
        if literals {
            for &source in &members.blocks {
                work.charge(1)?;
                let [source, destination] = function
                    .blocks
                    .get_disjoint_mut([source, preheader])
                    .expect("preheader is outside the loop");
                hoist_block(source, destination, scope, work)?;
            }
        }
        if work.release {
            let count = members.stable_prefix(function, layouts, work)?;
            if count != 0 {
                move_prefix(function, header, preheader, count, work)?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Visit {
    Unseen,
    Active,
    BackedgeTarget,
    Finished,
}

#[derive(Clone, Copy)]
struct TreeEdge {
    block: usize,
    parent: Option<usize>,
}

enum Step {
    Enter(TreeEdge),
    Leave(TreeEdge),
}

struct LoopSearch {
    states: Vec<Visit>,
    // Inner headers finish first, so an outer loop may hoist a literal again.
    candidates: Vec<(usize, usize)>,
}

impl LoopSearch {
    fn new(function: &MirFunction, work: &mut Work<'_>) -> Result<Self, MirVerificationError> {
        work.charge(function.blocks.len())?;
        let mut states = vec![Visit::Unseen; function.blocks.len()];
        let mut candidates = Vec::new();
        let mut pending = vec![Step::Enter(TreeEdge {
            block: function.entry.index(),
            parent: None,
        })];
        // Any dominance backedge targets a DFS ancestor. A DFS backedge alone
        // does not prove dominance, but avoids reverse searches in acyclic CFGs.
        while let Some(step) = pending.pop() {
            work.charge(1)?;
            match step {
                Step::Enter(edge) => match states[edge.block] {
                    Visit::Unseen => {
                        states[edge.block] = Visit::Active;
                        pending.push(Step::Leave(edge));
                        for target in terminator(&function.blocks[edge.block])
                            .successors()
                            .into_iter()
                            .rev()
                        {
                            pending.push(Step::Enter(TreeEdge {
                                block: target.index(),
                                parent: Some(edge.block),
                            }));
                        }
                    }
                    Visit::Active => states[edge.block] = Visit::BackedgeTarget,
                    Visit::BackedgeTarget | Visit::Finished => {}
                },
                Step::Leave(edge) => {
                    if states[edge.block] == Visit::BackedgeTarget
                        && let Some(parent) = edge.parent
                    {
                        candidates.push((edge.block, parent));
                    }
                    states[edge.block] = Visit::Finished;
                }
            }
        }
        Ok(Self { states, candidates })
    }
}

struct LoopMembers {
    marked_by: Vec<usize>,
    blocks: Vec<usize>,
}

impl LoopMembers {
    // The only loop-defined inputs available at header entry are
    // its block parameters. Later inputs can also name an earlier
    // result in the prefix. A frame home needs a separate write check.
    fn stable_prefix(
        &self,
        function: &MirFunction,
        layouts: &Layouts<'_>,
        work: &mut Work<'_>,
    ) -> Result<usize, MirVerificationError> {
        let header = &function.blocks[self.blocks[0]];
        let mut end = 0;
        for (i, op) in header.instructions.iter().enumerate() {
            work.charge(1)?;
            match op {
                Instruction::LoadLocal { .. } => {}
                Instruction::ReadAggregateField { field, .. } if layouts.stable(field) => {
                    end = i + 1
                }
                _ => break,
            }
        }
        if end == 0 {
            return Ok(0);
        }
        let mut written = HashSet::new();
        for &index in &self.blocks {
            work.charge(1)?;
            for op in &function.blocks[index].instructions {
                work.charge(1)?;
                if let Instruction::StoreLocal { local, .. } = op {
                    written.insert(*local);
                }
            }
        }
        let mut varying = HashSet::new();
        for parameter in &header.parameters {
            work.charge(1)?;
            varying.insert(parameter.temp);
        }
        let mut count = 0;
        for (i, op) in header.instructions[..end].iter().enumerate() {
            work.charge(1)?;
            match op {
                Instruction::LoadLocal { local, .. } if !written.contains(local) => {}
                Instruction::ReadAggregateField { base, .. } if !varying.contains(&base.temp) => {
                    count = i + 1
                }
                _ => break,
            }
        }
        Ok(count)
    }

    fn collect(
        &mut self,
        header: usize,
        preheader: usize,
        entry: usize,
        states: &[Visit],
        predecessors: &[Vec<usize>],
        work: &mut Work<'_>,
    ) -> Result<bool, MirVerificationError> {
        self.blocks.clear();
        self.blocks.push(header);
        self.marked_by[header] = header;
        let mut position = 0;
        // The DFS tree parent reaches the header without passing through it,
        // so it must be the preheader if one exists. Cut that entry edge and
        // walk backwards from all other incoming edges together. Reaching
        // entry would expose a path into a latch that bypasses the header.
        while let Some(&block) = self.blocks.get(position) {
            work.charge(1)?;
            position += 1;
            for &source in &predecessors[block] {
                work.charge(1)?;
                if block == header && source == preheader {
                    continue;
                }
                if source == entry || states[source] == Visit::Unseen {
                    return Ok(false);
                }
                if self.marked_by[source] != header {
                    self.marked_by[source] = header;
                    self.blocks.push(source);
                }
            }
        }
        Ok(true)
    }
}

fn terminator(block: &BasicBlock) -> &Terminator {
    block.terminator.as_ref().expect("verified terminator")
}

// Split only the edge that enters the loop. Preserve the header's
// incoming tuple, the checked reads' spans and scopes, and every latch.
// New blocks contain no writes and are never candidates for this sweep.
fn move_prefix(
    function: &mut MirFunction,
    header: usize,
    preheader: usize,
    count: usize,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let blocks = &mut function.blocks;
    work.charge(3 * blocks[header].instructions.len() + 1)?;
    let next = BlockId::new(blocks.len());
    let from = &mut blocks[preheader];
    let destination = if let Some(Terminator::Branch {
        then_block,
        else_block,
        ..
    }) = &mut from.terminator
    {
        let (edge, target) = if then_block.index() == header {
            (0, then_block)
        } else {
            (1, else_block)
        };
        debug_assert_eq!(target.index(), header);
        let jump = Terminator::Jump(mem::replace(target, next));
        let args = mem::take(&mut from.edge_arguments[edge]);
        let scope = from.terminator_scope;
        blocks.push(BasicBlock {
            parameters: Vec::new(),
            edge_arguments: [args, Vec::new()],
            instructions: Vec::new(),
            instruction_spans: Vec::new(),
            instruction_scopes: Vec::new(),
            terminator: Some(jump),
            terminator_span: None,
            terminator_scope: scope,
        });
        next.index()
    } else {
        preheader
    };
    let [source, destination] = blocks
        .get_disjoint_mut([header, destination])
        .expect("distinct loop entry");
    destination
        .instructions
        .extend(source.instructions.drain(..count));
    destination
        .instruction_spans
        .extend(source.instruction_spans.drain(..count));
    destination
        .instruction_scopes
        .extend(source.instruction_scopes.drain(..count));
    Ok(())
}

fn hoist_block(
    source: &mut BasicBlock,
    destination: &mut BasicBlock,
    scope: usize,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let before = destination.instructions.len();
    let mut kept = 0;
    for read in 0..source.instructions.len() {
        work.charge(1)?;
        let span = source.instruction_spans[read];
        let synthetic = span == Span::default() && source.instruction_scopes[read] == scope;
        if (work.release || synthetic) && scalar_load(&source.instructions[read]) {
            work.charge(3)?;
            destination
                .instructions
                .push(source.instructions[read].clone());
            // This preparation can execute before the guard. It must not claim
            // the literal's original statement was reached or expose its scope.
            destination.instruction_spans.push(Span::default());
            destination.instruction_scopes.push(scope);
            continue;
        }
        if kept != read {
            work.charge(6)?;
            source.instructions.swap(kept, read);
            source.instruction_spans.swap(kept, read);
            source.instruction_scopes.swap(kept, read);
        }
        kept += 1;
    }
    // Keep the guard next to its branch, including a negation of the
    // comparison. Move its consumers first so even one appended literal
    // can cross the entire chain. Leave the entry span at index zero.
    let after = destination.instructions.len();
    if after > before
        && let &Terminator::Branch { mut cond, .. } = terminator(destination)
    {
        for from in (1..before).rev() {
            let input = match destination.instructions[from] {
                Instruction::Unary { dst, operand, .. } if dst == cond => Some(operand),
                Instruction::Binary { dst, .. } if dst == cond => None,
                _ => break,
            };
            work.charge(3)?;
            let to = from + (after - before);
            destination.instructions.swap(from, to);
            destination.instruction_spans.swap(from, to);
            destination.instruction_scopes.swap(from, to);
            let Some(operand) = input else { break };
            cond = operand;
        }
    }
    while source.instructions.len() > kept {
        // Only the cloned scalar loads remain in the tail.
        let end = source.instructions.len().saturating_sub(256).max(kept);
        work.charge(3 * (source.instructions.len() - end))?;
        source.instructions.truncate(end);
        source.instruction_spans.truncate(end);
        source.instruction_scopes.truncate(end);
    }
    Ok(())
}

fn scalar_load(instruction: &Instruction) -> bool {
    // No operands, allocation, memory access or checked evaluation. The moved
    // definition keeps its SSA ID, and the preheader dominates its old block.
    instruction.legality().speculate
        && matches!(
            instruction,
            Instruction::LoadConst {
                constant: Constant::Unit
                    | Constant::Bool(_)
                    | Constant::Char(_)
                    | Constant::I32(_)
                    | Constant::I64(_)
                    | Constant::U64(_)
                    | Constant::F32(_)
                    | Constant::F64(_),
                ..
            }
        )
}
