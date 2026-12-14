//! After local copies have folded, a fresh object may have only
//! direct field reads and writes. Reuse ordinary local promotion for
//! all joins and loops. No pointer or alias can observe the new home.
use super::{Constructor, Layouts, Point, admit, admitted_struct_field, count_uses, same_type};
use crate::{
    function::{BasicBlock, MirFunction, MirLocal},
    ids::{LocalId, TempId},
    instruction::{Instruction, MirValue},
    passes::{Work, compaction, promotion},
    verify::MirVerificationError,
};
use kagari_base::identity::DefinitionKind;
use kagari_types::ty::{NominalTy, TyKind};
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
            && !function.effects.may_suspend
            // A relocated or inherited body can have a different
            // lexical accessor. Leave it for independent verification.
            && function.instance.generated.is_none()
            && function.instance.declaration.kind() == Some(DefinitionKind::Function)
        {
            // Replacing a wrapper can expose a child. Only a committed
            // removal of a struct-valued field can request another pass.
            // Recount all uses after SSA placement under the same ceiling.
            while work.used < ceiling {
                if !promote_layer(function, layouts, ceiling, work)? {
                    break;
                }
            }
        }
    }
    Ok(())
}

struct Extra {
    block: usize,
    pos: usize,
    local: LocalId,
    src: MirValue,
}

/// Return whether a committed promotion can expose a nested struct.
fn promote_layer(
    function: &mut MirFunction,
    layouts: &Layouts<'_>,
    ceiling: usize,
    work: &mut Work<'_>,
) -> Result<bool, MirVerificationError> {
    let mut bases = HashMap::<TempId, Vec<Point>>::new();
    let mut origins = Vec::new();
    for (block, body) in function.blocks.iter().enumerate() {
        work.charge(1)?;
        for (pos, op) in body.instructions.iter().enumerate() {
            work.charge(1)?;
            let base = match op {
                Instruction::MakeStruct {
                    dst,
                    fields,
                    structure,
                } if !fields.is_empty()
                    && structure.declaration.module() == function.instance.module() =>
                {
                    origins.push(((block, pos), dst.temp, fields.len()));
                    continue;
                }
                Instruction::ReadAggregateField { base, .. }
                | Instruction::WriteAggregateField { base, .. } => base,
                _ => continue,
            };
            bases.entry(base.temp).or_default().push((block, pos));
        }
    }
    if origins.is_empty() || bases.is_empty() {
        return Ok(false);
    }
    let uses = count_uses(function, work)?;
    let original = function.locals.len();
    // Keep the complete set of temporary homes within the current verifier bitsets.
    let temps = function.temps.len();
    let limit = usize::from(u16::MAX).min((temps + original).next_multiple_of(64) - temps);
    let mut undo = Vec::new();
    let mut extras = Vec::new();
    let mut exposed = false;
    for ((block, pos), temp, width) in origins {
        let home = function.locals.len();
        if home >= limit || work.used >= ceiling {
            break;
        }
        work.charge(1)?;
        let Some(sites) = bases.get(&temp) else {
            continue;
        };
        if sites.len() != uses[temp.index()] {
            continue;
        }
        if width > limit - home
            || function
                .debug
                .observes_statement(function.blocks[block].instruction_spans[pos])
        {
            continue;
        }
        let op = &function.blocks[block].instructions[pos];
        let Some(Constructor::Struct { owner, fields }) =
            admit(op, &function.semantic, layouts, admitted_struct_field, work)?
        else {
            continue;
        };
        if !eligible(function, owner, &fields, sites, work)? {
            continue;
        }
        // Inputs have already executed in source order. Admission gives us
        // exactly one SSA value per layout slot, even for reordered initializers.
        for (slot, initial) in fields.into_iter().enumerate() {
            work.charge(1)?;
            let src = initial.expect("complete admitted layout");
            let local = LocalId::new(home + slot);
            let ty = function.semantic.registers[&src.temp.index()].clone();
            exposed |= matches!(ty.kind(), TyKind::Struct(_));
            function.locals.push(MirLocal {
                name: String::new(),
                ty: src.ty,
            });
            function.semantic.locals.insert(local.index(), ty);
            if slot == 0 {
                let op = &mut function.blocks[block].instructions[pos];
                undo.push((
                    (block, pos),
                    mem::replace(op, Instruction::StoreLocal { local, src }),
                ));
            } else {
                extras.push(Extra {
                    block,
                    pos,
                    local,
                    src,
                });
            }
        }
        for &(b, i) in sites {
            work.charge(1)?;
            let op = &mut function.blocks[b].instructions[i];
            let next = match *op {
                Instruction::ReadAggregateField { dst, ref field, .. } => Instruction::LoadLocal {
                    local: LocalId::new(home + field.slot),
                    dst,
                },
                Instruction::WriteAggregateField {
                    value, ref field, ..
                } => Instruction::StoreLocal {
                    local: LocalId::new(home + field.slot),
                    src: value,
                },
                _ => unreachable!("recorded direct field access"),
            };
            undo.push(((b, i), mem::replace(op, next)));
        }
    }
    if !undo.is_empty() {
        if !place(function, original, &extras, ceiling, work)? {
            exposed = false;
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
    Ok(exposed)
}

// All points still use original coordinates. Preflight the three columns
// (allocation and writes) together, then expand each affected block once.
fn place(
    function: &mut MirFunction,
    original: usize,
    extras: &[Extra],
    ceiling: usize,
    work: &mut Work<'_>,
) -> Result<bool, MirVerificationError> {
    let groups = || extras.chunk_by(|a, b| a.block == b.block);
    let mut available = ceiling.saturating_sub(work.used);
    for group in groups() {
        let rows = function.blocks[group[0].block].instructions.len() + group.len();
        let Some(left) = available.checked_sub(6 * rows) else {
            return Ok(false);
        };
        available = left;
    }
    for group in groups() {
        expand(&mut function.blocks[group[0].block], group, work)?;
    }
    if promotion::try_commit(function, original, ceiling, work)? {
        return Ok(true);
    }
    // A soft skip must restore original coordinates before undo, even
    // in unreachable blocks. A hard error discards the unpublished module.
    for group in groups() {
        let indices = group
            .iter()
            .enumerate()
            .map(|(offset, extra)| extra.pos + 1 + offset);
        compaction::compact_block(&mut function.blocks[group[0].block], indices, work)?;
    }
    Ok(false)
}

fn expand(
    block: &mut BasicBlock,
    extras: &[Extra],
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
    let mut pending = extras.iter().peekable();
    for (pos, ((op, span), scope)) in rows.enumerate() {
        let mut push = |instruction| {
            block.instructions.push(instruction);
            block.instruction_spans.push(span);
            block.instruction_scopes.push(scope);
        };
        work.charge(3)?;
        push(op);
        while let Some(extra) = pending.next_if(|extra| extra.pos == pos) {
            work.charge(3)?;
            push(Instruction::StoreLocal {
                local: extra.local,
                src: extra.src,
            });
        }
    }
    debug_assert!(pending.next().is_none());
    Ok(())
}

fn eligible(
    function: &MirFunction,
    owner: &NominalTy,
    fields: &[Option<MirValue>],
    sites: &[Point],
    work: &mut Work<'_>,
) -> Result<bool, MirVerificationError> {
    for &(b, i) in sites {
        work.charge(1)?;
        let block = &function.blocks[b];
        let (field, other) = match &block.instructions[i] {
            Instruction::ReadAggregateField { field, dst, .. } => (field, *dst),
            Instruction::WriteAggregateField { field, value, .. } => (field, *value),
            _ => return Ok(false),
        };
        let Some(&Some(initial)) = fields.get(field.slot) else {
            return Ok(false);
        };
        if &field.owner != owner
            || !same_type(&function.semantic, initial, other)
            || function
                .debug
                .observes_statement(block.instruction_spans[i])
        {
            return Ok(false);
        }
    }
    Ok(true)
}
