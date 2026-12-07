//! Block-local aggregate load forwarding and proven constructor elision.
use super::{PassStatistics, Work};
use crate::{
    function::{BasicBlock, MirModule},
    ids::TempId,
    instruction::{AggregateFieldRef, Instruction, MirValue},
    verify::MirVerificationError,
};
use kagari_exec::slots::SemanticSlots;
use std::collections::HashMap;

mod constructors;

#[cfg(test)]
mod tests;

/// Rewrite previously verified SSA. Reverify before publishing the result, and
/// discard the edited module if work accounting or cancellation fails.
pub(super) fn apply(
    module: &mut MirModule,
    statistics: &mut PassStatistics,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    constructors::apply(module, statistics, work)?;
    for function in &mut module.functions {
        for block in &mut function.blocks {
            forward_loads(block, &function.semantic, work)?;
        }
    }
    Ok(())
}

#[derive(PartialEq, Eq, Hash)]
enum Load<'a> {
    Field(TempId, &'a AggregateFieldRef),
    Index(TempId, TempId),
}

fn forward_loads(
    block: &mut BasicBlock,
    semantic: &SemanticSlots,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    work.charge(1)?;
    let mut available = HashMap::new();
    let mut rewrites = Vec::new();
    for (position, instruction) in block.instructions.iter().enumerate() {
        work.charge(1)?;
        let (load, dst) = match instruction {
            Instruction::ReadAggregateField { dst, base, field } => {
                (Load::Field(base.temp, field), *dst)
            }
            Instruction::ReadAggregateIndex { dst, base, index } => {
                (Load::Index(base.temp, index.temp), *dst)
            }
            _ => {
                if memory_barrier(instruction) {
                    available = HashMap::new();
                }
                continue;
            }
        };
        // The first read still executes: reaching the second proves that the
        // same receiver, projection and bounds passed their checks in this region.
        let previous = available.entry(load).or_insert(dst);
        if *previous != dst && same_type(semantic, dst, *previous) {
            rewrites.push((
                position,
                Instruction::Move {
                    dst,
                    src: *previous,
                },
            ));
        }
    }
    for (position, replacement) in rewrites {
        work.charge(1)?;
        block.instructions[position] = replacement;
    }
    Ok(())
}

fn same_type(semantic: &SemanticSlots, a: MirValue, b: MirValue) -> bool {
    a.ty == b.ty
        && semantic.registers.get(&a.temp.index()) == semantic.registers.get(&b.temp.index())
}

fn memory_barrier(instruction: &Instruction) -> bool {
    // Even a different SSA receiver (including one with read-only access) may
    // alias a writable receiver. Path reads may execute virtual accesses, and
    // module reads/writes may enter initializers.
    let effects = instruction.effects();
    matches!(instruction, Instruction::Call { .. })
        || effects.calls
        || effects.may_suspend
        || effects.writes_aggregate
        || effects.reads_path
        || effects.writes_path
}
