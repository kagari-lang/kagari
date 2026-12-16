//! Forward immutable temporary values through copies and local bindings. Heap
//! loads, module reads and cell reads remain observable operations. Stores to
//! locals remain explicit commits; no mutable referent is folded.
use crate::{
    function::{MirFunction, MirModule},
    ids::TempId,
    instruction::{Constant, Instruction, MirValue},
    passes::{PassStatistics, Work, scalar::is_scalar},
    verify::MirVerificationError,
};

use kagari_exec::operations::BinaryOp;
use std::{collections::HashMap, mem};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ConstantKey {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U64(u64),
    F32(u32),
    F64(u64),
    Char(char),
}

impl ConstantKey {
    fn from_constant(value: &Constant) -> Option<Self> {
        Some(match value {
            Constant::Unit => Self::Unit,
            Constant::Bool(v) => Self::Bool(*v),
            Constant::I32(v) => Self::I32(*v),
            Constant::I64(v) => Self::I64(*v),
            Constant::U64(v) => Self::U64(*v),
            Constant::F32(v) => Self::F32(v.to_bits()),
            Constant::F64(v) => Self::F64(v.to_bits()),
            Constant::Str(_) => return None,
            Constant::Char(v) => Self::Char(*v),
        })
    }
}

pub(super) fn simplify(
    module: &mut MirModule,
    statistics: &mut PassStatistics,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    for function in &mut module.functions {
        simplify_function(function, statistics, work)?;
    }
    Ok(())
}

fn simplify_function(
    function: &mut MirFunction,
    statistics: &mut PassStatistics,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    work.charge(function.temps.len())?;
    let mut definitions = vec![0usize; function.temps.len()];
    // An identity cast also validates the source carrier. Forward it only
    // when the defining instruction already guarantees the exact domain.
    let mut canonical = vec![false; function.temps.len()];
    for instruction in function.blocks.iter().flat_map(|block| &block.instructions) {
        work.charge(1)?;
        if let Some(dst) = instruction.output() {
            definitions[dst.temp.index()] += 1;
            canonical[dst.temp.index()] = matches!(
                instruction,
                Instruction::Numeric { .. }
                    | Instruction::Binary {
                        op: BinaryOp::Numeric(_),
                        ..
                    }
                    | Instruction::Convert { .. }
            );
        }
    }
    for parameter in function.blocks.iter().flat_map(|block| &block.parameters) {
        work.charge(1)?;
        definitions[parameter.temp.index()] += 1;
    }
    let mut aliases = identities(function);
    let mut changed = false;
    let semantic = &function.semantic.registers;
    let carriers = &function.carriers.registers;
    let same = |a: MirValue, b: MirValue| {
        a.ty == b.ty
            && semantic.get(&a.temp.index()) == semantic.get(&b.temp.index())
            && carriers.get(&a.temp.index()) == carriers.get(&b.temp.index())
    };

    let order = function
        .emission_order()
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    let mut predecessors = vec![Vec::new(); function.blocks.len()];
    for (index, block) in function.blocks.iter().enumerate() {
        if let Some(terminator) = &block.terminator {
            for successor in terminator.successors() {
                work.charge(1)?;
                predecessors[successor.index()].push(index);
            }
        }
    }
    let mut outgoing: Vec<Option<Vec<Option<MirValue>>>> = vec![None; function.blocks.len()];
    for index in order {
        work.charge(function.locals.len())?;
        // Meet immutable snapshots, never mutable referents. Every incoming edge
        // must already prove the same definition. Loop backedges or unprocessed
        // predecessors decline forwarding.
        let mut locals = vec![None; function.locals.len()];
        if index != function.entry.index()
            && !predecessors[index].is_empty()
            && predecessors[index]
                .iter()
                .all(|&predecessor| outgoing[predecessor].is_some())
        {
            for (local, fact) in locals.iter_mut().enumerate() {
                let candidate = outgoing[predecessors[index][0]]
                    .as_ref()
                    .expect("processed predecessor")[local];
                for &predecessor in &predecessors[index] {
                    work.charge(1)?;
                    if outgoing[predecessor]
                        .as_ref()
                        .expect("processed predecessor")[local]
                        != candidate
                    {
                        *fact = None;
                        break;
                    }
                    *fact = candidate;
                }
            }
        }
        // Cross-block reuse needs dominance, handled by Release CSE.
        let mut constants = HashMap::new();
        let block = &mut function.blocks[index];
        let mut retained = Vec::with_capacity(block.instructions.len());
        let mut spans = Vec::with_capacity(block.instructions.len());
        let mut scopes = Vec::with_capacity(block.instructions.len());
        for ((mut instruction, span), scope) in mem::take(&mut block.instructions)
            .into_iter()
            .zip(mem::take(&mut block.instruction_spans))
            .zip(mem::take(&mut block.instruction_scopes))
        {
            work.charge(1 + instruction.inputs().len())?;
            instruction.rewrite_inputs(|value| *value = aliases[value.temp.index()]);
            let mut remove = false;
            if let Instruction::Convert {
                dst,
                src,
                conversion,
            } = &instruction
                && conversion.source == conversion.target
                && canonical[src.temp.index()]
                && definitions[src.temp.index()] == 1
                && same(*dst, *src)
            {
                instruction = Instruction::Move {
                    dst: *dst,
                    src: *src,
                };
            }
            match &instruction {
                Instruction::LoadConst { dst, constant } if definitions[dst.temp.index()] == 1 => {
                    if let Some(key) = ConstantKey::from_constant(constant) {
                        let key = (key, semantic.get(&dst.temp.index()).cloned());
                        if let Some(previous) = constants.get(&key) {
                            aliases[dst.temp.index()] = *previous;
                            statistics.constants_reused += 1;
                        } else {
                            constants.insert(key, *dst);
                        }
                        remove = aliases[dst.temp.index()] != *dst;
                    }
                }
                Instruction::LoadLocal { dst, local } if definitions[dst.temp.index()] == 1 => {
                    if let Some(previous) = locals[local.index()]
                        && same(*dst, previous)
                    {
                        aliases[dst.temp.index()] = previous;
                        statistics.copies_removed += 1;
                        remove = true;
                    }
                    locals[local.index()] = Some(aliases[dst.temp.index()]);
                }
                Instruction::StoreLocal { local, src } => {
                    locals[local.index()] = (definitions[src.temp.index()] == 1).then_some(*src);
                }
                Instruction::Move { dst, src }
                    if definitions[dst.temp.index()] == 1
                        && definitions[src.temp.index()] == 1
                        && same(*dst, *src) =>
                {
                    aliases[dst.temp.index()] = *src;
                    statistics.copies_removed += 1;
                    remove = true;
                }
                _ => {}
            }
            let effects = instruction.effects();
            if effects.calls {
                work.charge(locals.len())?;
                // Only StoreLocal can change a caller's direct scalar slot.
                // Captured mutable locals have a cell carrier, even for i32.
                if work.release && !effects.may_suspend {
                    for fact in &mut locals {
                        if fact.is_some_and(|v| !is_scalar(v.ty)) {
                            *fact = None;
                        }
                    }
                } else {
                    locals.fill(None);
                }
            }
            changed |= remove;
            if remove && !work.release && function.debug.observes_statement(span) {
                // Keep the observation at its original scope without rereading the local.
                // Uses still receive the alias; DCE can coalesce identical adjacent stops.
                let dst = instruction.output().expect("forwarded definition");
                instruction = Instruction::Move {
                    dst,
                    src: aliases[dst.temp.index()],
                };
                remove = false;
            }
            if !remove {
                retained.push(instruction);
                spans.push(span);
                scopes.push(scope);
            }
        }
        block.instructions = retained;
        block.instruction_spans = spans;
        block.instruction_scopes = scopes;
        outgoing[index] = Some(locals);
    }
    if !changed {
        return Ok(());
    }
    flatten(&mut aliases, work)?;
    rewrite(function, &aliases, work)
}

pub(super) fn identities(function: &MirFunction) -> Vec<MirValue> {
    function
        .temps
        .iter()
        .enumerate()
        .map(|(index, temp)| MirValue {
            temp: TempId::new(index),
            ty: temp.ty,
        })
        .collect()
}

// Compress chains in either definition order, including aliases through joins.
pub(super) fn resolve(
    aliases: &mut [MirValue],
    mut value: MirValue,
    work: &mut Work<'_>,
) -> Result<MirValue, MirVerificationError> {
    while aliases[value.temp.index()].temp != value.temp {
        work.charge(1)?;
        let next = aliases[value.temp.index()];
        aliases[value.temp.index()] = aliases[next.temp.index()];
        value = next;
    }
    Ok(value)
}

pub(super) fn flatten(
    aliases: &mut [MirValue],
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    work.charge(aliases.len())?;
    for index in 0..aliases.len() {
        let value = aliases[index];
        aliases[index] = resolve(aliases, value, work)?;
    }
    Ok(())
}

pub(super) fn rewrite(
    function: &mut MirFunction,
    aliases: &[MirValue],
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    for block in &mut function.blocks {
        for instruction in &mut block.instructions {
            work.charge(1 + instruction.inputs().len())?;
            instruction.rewrite_inputs(|value| *value = aliases[value.temp.index()]);
        }
        work.charge(1)?;
        if let Some(terminator) = &mut block.terminator {
            terminator.rewrite_input(|value| *value = aliases[value.temp.index()]);
        }
        for value in block.edge_arguments.iter_mut().flatten() {
            work.charge(1)?;
            *value = aliases[value.temp.index()];
        }
    }

    Ok(())
}
