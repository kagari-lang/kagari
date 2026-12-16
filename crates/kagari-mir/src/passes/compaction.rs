//! Stable, aligned editing of instructions, parameters and blocks.
use crate::{
    function::{BasicBlock, MirFunction},
    ids::BlockId,
    instruction::{Instruction, MirValue, Terminator},
    passes::{
        Work, copies,
        dead::{BlockEdit, RemovalPlan},
    },
    verify::MirVerificationError,
};
use std::mem;

/// Mutate only unpublished MIR, using the exact grouped output of `dead::find`.
/// Errors may leave raw blocks partially compacted; the caller must discard them.
pub(super) fn apply(
    functions: &mut [MirFunction],
    removals: &RemovalPlan,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    apply_instructions(functions, &removals.instructions, work)?;
    for (index, edits) in &removals.blocks {
        compact_cfg(&mut functions[*index], edits, work)?;
    }
    // Only surviving operands need rewriting. Block IDs may change, but SSA IDs do not.
    for (index, aliases) in &removals.rewrites {
        copies::rewrite(&mut functions[*index], aliases, work)?;
    }
    Ok(())
}

// Consume existing groups directly without sorting or per-block scratch.
fn apply_instructions(
    functions: &mut [MirFunction],
    mut removals: &[(usize, usize, usize)],
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    while let Some(&(function, block, _)) = removals.first() {
        let mut end = 0;
        while end < removals.len() && (removals[end].0, removals[end].1) == (function, block) {
            work.charge(1)?;
            end += 1;
        }
        compact_block(
            &mut functions[function].blocks[block],
            removals[..end].iter().rev().map(|&(_, _, index)| index),
            work,
        )?;
        removals = &removals[end..];
    }
    Ok(())
}

/// Insert operations after ascending original positions, inheriting their spans
/// and scopes. Multiple operations at the same position keep their input order.
pub(super) fn expand_block(
    block: &mut BasicBlock,
    extras: impl ExactSizeIterator<Item = (usize, Instruction)>,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let size = block.instructions.len() + extras.len();
    work.charge(3 * size)?;
    let rows = mem::take(&mut block.instructions)
        .into_iter()
        .zip(mem::take(&mut block.instruction_spans))
        .zip(mem::take(&mut block.instruction_scopes));
    block.instructions.reserve_exact(size);
    block.instruction_spans.reserve_exact(size);
    block.instruction_scopes.reserve_exact(size);
    let mut pending = extras.peekable();
    for (pos, ((op, span), scope)) in rows.enumerate() {
        let mut push = |instruction| {
            block.instructions.push(instruction);
            block.instruction_spans.push(span);
            block.instruction_scopes.push(scope);
        };
        work.charge(3)?;
        push(op);
        while let Some((_, instruction)) = pending.next_if(|(after, _)| *after == pos) {
            work.charge(3)?;
            push(instruction);
        }
    }
    debug_assert!(pending.next().is_none());
    Ok(())
}

/// Indices must be valid, unique and ascending. Keep spans and scopes aligned.
pub(super) fn compact_block(
    block: &mut BasicBlock,
    removals: impl Iterator<Item = usize>,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let mut removals = removals.peekable();
    let mut retained = 0;
    for read in 0..block.instructions.len() {
        work.charge(1)?;
        if removals.peek() == Some(&read) {
            removals.next();
            continue;
        }
        if retained != read {
            // Two relocated elements per column; the same keep decision controls
            // all three swaps. Dead entries accumulate in the unpublished tail.
            work.charge(6)?;
            block.instructions.swap(retained, read);
            block.instruction_spans.swap(retained, read);
            block.instruction_scopes.swap(retained, read);
        }
        retained += 1;
    }
    debug_assert!(removals.next().is_none());
    truncate_instructions(block, retained, work)
}

fn truncate_instructions(
    block: &mut BasicBlock,
    retained: usize,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    // Instruction destruction also traverses the dead tail. Bound each batch so
    // a large all-dead block cannot defer cancellation until after bulk cleanup.
    while block.instructions.len() > retained {
        let end = block.instructions.len().saturating_sub(256).max(retained);
        work.charge(3 * (block.instructions.len() - end))?;
        block.instructions.truncate(end);
        block.instruction_spans.truncate(end);
        block.instruction_scopes.truncate(end);
    }
    Ok(())
}

fn compact_cfg(
    function: &mut MirFunction,
    edits: &[BlockEdit],
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    debug_assert_eq!(function.blocks.len(), edits.len());
    work.charge(edits.len())?;
    let mut remap = Vec::with_capacity(edits.len());
    let mut retained = 0;
    for edit in edits {
        work.charge(1)?;
        remap.push(match edit {
            BlockEdit::Remove => None,
            BlockEdit::Keep { .. } => {
                let id = BlockId::new(retained);
                retained += 1;
                Some(id)
            }
        });
    }

    let blocks = &mut function.blocks;
    for (index, edit) in edits.iter().enumerate() {
        work.charge(1)?;
        let BlockEdit::Keep { dead_parameters } = edit else {
            continue;
        };
        let block = &mut blocks[index];
        compact_values(&mut block.parameters, dead_parameters, work)?;
        let term = block.terminator.as_mut().expect("sealed terminator");
        // Filter each argument vector by its original target before renumbering.
        for (ordinal, target) in term.successors().into_iter().enumerate() {
            work.charge(1)?;
            let BlockEdit::Keep { dead_parameters } = &edits[target.index()] else {
                unreachable!("retained successor");
            };
            compact_values(&mut block.edge_arguments[ordinal], dead_parameters, work)?;
        }
        match term {
            Terminator::Jump(target) => *target = remap[target.index()].expect("retained jump"),
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } => {
                *then_block = remap[then_block.index()].expect("retained branch target");
                *else_block = remap[else_block.index()].expect("retained branch target");
            }
            Terminator::Return(_) | Terminator::Unreachable => {}
        }
        let new = remap[index].expect("retained block").index();
        if new != index {
            work.charge(2)?;
            blocks.swap(new, index);
        }
    }
    function.entry = remap[function.entry.index()].expect("retained entry");
    while blocks.len() > retained {
        let block = blocks.last_mut().expect("removed block");
        truncate_instructions(block, 0, work)?;
        work.charge(
            1 + block.parameters.len()
                + block.edge_arguments[0].len()
                + block.edge_arguments[1].len(),
        )?;
        blocks.pop();
    }
    Ok(())
}

fn compact_values(
    values: &mut Vec<MirValue>,
    removals: &[usize],
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    if removals.is_empty() {
        return Ok(());
    }
    let mut removals = removals.iter().copied().peekable();
    let mut retained = 0;
    for read in 0..values.len() {
        work.charge(1)?;
        if removals.peek() == Some(&read) {
            removals.next();
        } else {
            if retained != read {
                work.charge(1)?;
                values[retained] = values[read];
            }
            retained += 1;
        }
    }
    debug_assert!(removals.next().is_none());
    values.truncate(retained);
    Ok(())
}

#[cfg(test)]
mod tests;
