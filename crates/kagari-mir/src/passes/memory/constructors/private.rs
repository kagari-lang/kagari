//! After local copies have folded, a fresh object may have only
//! direct field reads and writes. Reuse ordinary local promotion for
//! all joins and loops. No pointer or alias can observe the new home.
use super::{Constructor, Layouts, Point, admit, count_uses, same_type};
use crate::{
    function::{MirFunction, MirLocal},
    ids::{LocalId, TempId},
    instruction::{Instruction, MirValue},
    passes::{Work, promotion},
    verify::MirVerificationError,
};
use kagari_base::identity::DefinitionKind;
use std::{collections::HashMap, mem};

pub(super) fn promote(
    functions: &mut [MirFunction],
    layouts: &Layouts<'_>,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let ceiling = work.used + work.limit.saturating_sub(work.used) / 4;
    for function in functions {
        if work.used >= ceiling {
            break;
        }
        work.charge(1)?;
        if function.effects.allocates
            && function.effects.writes_aggregate
            && !function.effects.may_suspend
            // A relocated or inherited body can have a different
            // lexical accessor. Leave it for independent verification.
            && function.instance.generated.is_none()
            && function.instance.declaration.kind()==Some(DefinitionKind::Function)
        {
            replace(function, layouts, ceiling, work)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Accesses {
    writes: bool,
    sites: Vec<Point>,
}

fn replace(
    function: &mut MirFunction,
    layouts: &Layouts<'_>,
    ceiling: usize,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let mut bases = HashMap::<TempId, Accesses>::new();
    let mut origins = Vec::new();
    let mut has_write = false;
    for (block, body) in function.blocks.iter().enumerate() {
        work.charge(1)?;
        for (pos, op) in body.instructions.iter().enumerate() {
            work.charge(1)?;
            let (base, write) = match op {
                Instruction::MakeStruct {
                    dst,
                    fields,
                    structure,
                } if fields.len() == 1
                    && structure.declaration.module() == function.instance.module() =>
                {
                    origins.push(((block, pos), dst.temp));
                    continue;
                }
                Instruction::ReadAggregateField { base, .. } => (*base, false),
                Instruction::WriteAggregateField { base, .. } => (*base, true),
                _ => continue,
            };
            let uses = bases.entry(base.temp).or_default();
            has_write |= write;
            uses.writes |= write;
            uses.sites.push((block, pos));
        }
    }
    if origins.is_empty() || !has_write {
        return Ok(());
    }
    let uses = count_uses(function, work)?;
    let original = function.locals.len();
    let mut undo = Vec::new();
    for ((block, pos), temp) in origins {
        work.charge(1)?;
        let Some(access) = bases.get(&temp) else {
            continue;
        };
        if !access.writes || access.sites.len() != uses[temp.index()] {
            continue;
        }
        let home = function.locals.len();
        // Bound temporary width by the existing verifier bitsets.
        if home >= usize::from(u16::MAX) || (function.temps.len() + home).is_multiple_of(64) {
            break;
        }
        if function
            .debug
            .observes_statement(function.blocks[block].instruction_spans[pos])
        {
            continue;
        }
        let op = &function.blocks[block].instructions[pos];
        let Some(Constructor::Struct { fields, .. }) =
            admit(op, &function.semantic, layouts, work)?
        else {
            continue;
        };
        let Some(initial) = fields[0] else {
            continue;
        };
        if !eligible(function, initial, &access.sites, work)? {
            continue;
        }
        let local = LocalId::new(home);
        let ty = function.semantic.registers[&initial.temp.index()].clone();
        function.locals.push(MirLocal {
            name: String::new(),
            ty: initial.ty,
        });
        function.semantic.locals.insert(home, ty);
        undo.push((
            (block, pos),
            mem::replace(
                &mut function.blocks[block].instructions[pos],
                Instruction::StoreLocal {
                    local,
                    src: initial,
                },
            ),
        ));
        for &(b, i) in &access.sites {
            work.charge(1)?;
            let op = &mut function.blocks[b].instructions[i];
            let next = match *op {
                Instruction::ReadAggregateField { dst, .. } => {
                    Instruction::LoadLocal { local, dst }
                }
                Instruction::WriteAggregateField { value, .. } => {
                    Instruction::StoreLocal { local, src: value }
                }
                _ => unreachable!("recorded direct field access"),
            };
            undo.push(((b, i), mem::replace(op, next)));
        }
    }
    if !undo.is_empty() {
        // The raw module can be discarded on a hard error. A normal
        // placement skip must preserve the exact original instructions,
        // spans and effect summary, including in unreachable blocks.
        if !promotion::try_commit(function, original, ceiling, work)? {
            for ((block, pos), op) in undo {
                work.charge(1)?;
                function.blocks[block].instructions[pos] = op;
            }
        }
        for index in original..function.locals.len() {
            work.charge(1)?;
            function.semantic.locals.remove(&index);
        }
        function.locals.truncate(original);
    }
    Ok(())
}

fn eligible(
    function: &MirFunction,
    initial: MirValue,
    sites: &[Point],
    work: &mut Work<'_>,
) -> Result<bool, MirVerificationError> {
    for &(b, i) in sites {
        work.charge(1)?;
        let block = &function.blocks[b];
        let other = match block.instructions[i] {
            Instruction::ReadAggregateField { dst, .. } => dst,
            Instruction::WriteAggregateField { value, .. } => value,
            _ => return Ok(false),
        };
        if !same_type(&function.semantic, initial, other)
            || function
                .debug
                .observes_statement(block.instruction_spans[i])
        {
            return Ok(false);
        }
    }
    Ok(true)
}
