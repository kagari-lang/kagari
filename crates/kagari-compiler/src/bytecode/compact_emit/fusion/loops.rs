use super::{
    Tail, TailKind,
    branches::{exact, forward, same_scope},
};
use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::word::Opcode;
use kagari_exec::operations::BinaryOp;
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    ids::{BlockId, LocalId},
    instruction::{Constant, Instruction, MirValue, Terminator},
};
use kagari_types::{integer::IntegerOp, scalar::BuiltinType, ty::TyKind};

/// Match a single-block induction tail and its otherwise empty, uniquely owned
/// `continue` block. The old load is retained; the prefix (including any traps
/// or completed effects) is executed normally before the checked update.
pub(super) fn select(
    function: &MirFunction,
    uses: &[u8],
    incoming: &[u8],
    block_id: usize,
    cancel: &CancellationToken,
) -> Result<Option<(Tail, BlockId)>, EmitError> {
    let block = &function.blocks[block_id];
    let head = BlockId::new(block_id);
    let Some(&Terminator::Branch {
        cond, then_block, ..
    }) = block.terminator.as_ref()
    else {
        return Ok(None);
    };
    if !forward(function, block_id, then_block)
        || incoming[then_block.index()] != 1
        || !block.edge_arguments[0].is_empty()
        || head == function.entry
    {
        return Ok(None);
    }
    let transfer = &function.blocks[then_block.index()];
    if !transfer.parameters.is_empty()
        || !transfer.instructions.is_empty()
        || !transfer.edge_arguments[0].is_empty()
        || !matches!(transfer.terminator, Some(Terminator::Jump(target)) if target == head)
        || transfer.terminator_scope != block.terminator_scope
    {
        return Ok(None);
    }
    let Some(tail) = Induction::recognize(function, block, uses, cond) else {
        return Ok(None);
    };
    // The old index must be a same-block load of this exact local, with no
    // intervening store. Ordinary scalar locals are not addressable or aliased.
    for instruction in block.instructions[..tail.start].iter().rev() {
        check_cancel(cancel)?;
        if matches!(instruction, Instruction::StoreLocal { local, .. } if *local == tail.index) {
            break;
        }
        if instruction.output() == Some(tail.old) {
            if matches!(instruction, Instruction::LoadLocal { local, .. } if *local == tail.index) {
                return Ok(Some((
                    Tail {
                        start: tail.start,
                        kind: TailKind::Loop {
                            opcode: tail.opcode,
                            index: tail.index,
                            limit: tail.limit,
                            step: tail.step,
                            head,
                            update: block
                                .instruction_spans
                                .get(tail.start + 1)
                                .copied()
                                .unwrap_or(function.debug.source_span),
                            back_edge: transfer
                                .terminator_span
                                .unwrap_or(function.debug.source_span),
                        },
                    },
                    then_block,
                )));
            }
            break;
        }
    }
    Ok(None)
}

struct Induction {
    opcode: Opcode,
    start: usize,
    old: MirValue,
    index: LocalId,
    limit: LocalId,
    step: i8,
}

impl Induction {
    fn recognize(
        function: &MirFunction,
        block: &BasicBlock,
        uses: &[u8],
        condition: MirValue,
    ) -> Option<Self> {
        let (before_compare, operands) = block.instructions.split_last()?;
        let Instruction::Binary {
            dst,
            op: BinaryOp::Lt,
            lhs: observed,
            rhs: bound,
        } = *before_compare
        else {
            return None;
        };
        let [
            prefix @ ..,
            Instruction::LoadLocal {
                dst: read_limit,
                local: limit,
            },
        ] = operands
        else {
            return None;
        };
        if dst != condition || bound != *read_limit || !exact(function, dst, BuiltinType::Bool) {
            return None;
        }
        // The local-forwarding pass may replace the reload with the exact
        // value that was just stored. Admit either form, never a stale load.
        let (prefix, reloaded) = if let [prefix @ .., Instruction::LoadLocal { dst, local }] =
            prefix
            && *dst == observed
        {
            (prefix, Some(*local))
        } else {
            (prefix, None)
        };
        let [
            earlier @ ..,
            Instruction::LoadConst {
                dst: literal,
                constant,
            },
            add,
            Instruction::StoreLocal {
                local: index,
                src: updated,
            },
        ] = prefix
        else {
            return None;
        };
        let (opcode, scalar, step) = match *constant {
            Constant::I32(step) => (Opcode::ForLoopI32, BuiltinType::I32, i64::from(step)),
            Constant::I64(step) => (Opcode::ForLoopI64, BuiltinType::I64, step),
            _ => return None,
        };
        let (sum, old, rhs) = match *add {
            Instruction::Binary {
                dst,
                op: BinaryOp::Add,
                lhs,
                rhs,
            } => (dst, lhs, rhs),
            Instruction::Numeric {
                dst,
                operation,
                lhs,
                rhs: Some(rhs),
            } if operation.op == IntegerOp::CheckedAdd && operation.input == scalar => {
                (dst, lhs, rhs)
            }
            _ => return None,
        };
        let start = earlier.len();
        if old == rhs || rhs != *literal || sum != *updated || index == limit
            || reloaded.map_or(observed != sum, |local| local != *index)
            || ![*literal, old, sum, observed, bound].into_iter().all(|value| exact(function, value, scalar))
            || ![*index, *limit].into_iter().all(|local| matches!(function.local_type(local), Some(MirTy::Value(ty)) if *ty.kind() == TyKind::Builtin(scalar)))
            || !same_scope(block, start)
            || [(*literal, 1), (sum, if reloaded.is_some() { 1 } else { 2 }), (observed, if reloaded.is_some() { 1 } else { 2 }), (bound, 1), (condition, 1)]
                .into_iter().any(|(value, count)| uses[value.temp.index()] != count)
        {
            return None;
        }
        Some(Self {
            opcode,
            start,
            old,
            index: *index,
            limit: *limit,
            step: i8::try_from(step).ok()?,
        })
    }
}
