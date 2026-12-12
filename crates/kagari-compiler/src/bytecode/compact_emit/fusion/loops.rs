use super::{
    LoopLimit, Tail, TailKind,
    branches::{condition, exact, forward, same_scope},
};
use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::operations::{BinaryOp, LoopPredicate};
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    ids::{BlockId, LocalId},
    instruction::{Instruction, MirValue, Terminator},
};
use kagari_types::{integer::IntegerOp, scalar::BuiltinType, ty::TyKind};

/// Match an induction tail with a direct back edge or an empty, uniquely
/// owned `continue` block. The prefix still executes before the checked update.
pub(super) fn select(
    function: &MirFunction,
    uses: &[u8],
    literals: &[Option<(BuiltinType, i64)>],
    incoming: &[u8],
    block_id: usize,
    cancel: &CancellationToken,
) -> Result<Option<(Tail, Option<BlockId>)>, EmitError> {
    let block = &function.blocks[block_id];
    let Some(&Terminator::Branch {
        cond, then_block, ..
    }) = block.terminator.as_ref()
    else {
        return Ok(None);
    };
    if !block.edge_arguments[0].is_empty() || BlockId::new(block_id) == function.entry {
        return Ok(None);
    }
    let (head, transfer) = if forward(function, block_id, then_block) {
        let transfer = &function.blocks[then_block.index()];
        if incoming[then_block.index()] != 1
            || !transfer.parameters.is_empty()
            || !transfer.instructions.is_empty()
            || !transfer.edge_arguments[0].is_empty()
            || !matches!(transfer.terminator, Some(Terminator::Jump(target)) if target.index() == block_id)
            || transfer.terminator_scope != block.terminator_scope
        {
            return Ok(None);
        }
        (BlockId::new(block_id), Some(then_block))
    } else if then_block != function.entry {
        (then_block, None)
    } else {
        return Ok(None);
    };
    let Some(tail) = Induction::recognize(function, block, uses, literals, cond) else {
        return Ok(None);
    };
    let mut stable_counter = tail.old_in_tail.then_some(true);
    let mut has_physical_prefix = head.index() != block_id;
    for instruction in block.instructions[..tail.start].iter().rev() {
        check_cancel(cancel)?;
        // A local-only prefix can vanish during slot coalescing. ForLoop's
        // self edge still has to go to a strictly earlier physical word.
        has_physical_prefix |= matches!(
            instruction,
            Instruction::Binary { .. }
                | Instruction::Numeric { .. }
                | Instruction::Unary { .. }
                | Instruction::Convert { .. }
                | Instruction::ReadAggregateField { .. }
                | Instruction::WriteAggregateField { .. }
                | Instruction::ReadAggregateIndex { .. }
                | Instruction::WriteAggregateIndex { .. }
        );
        if stable_counter.is_none() {
            if matches!(instruction, Instruction::StoreLocal { local, .. } if *local == tail.index)
            {
                return Ok(None);
            }
            if instruction.output() == Some(tail.old) {
                stable_counter = Some(counter_load(instruction, tail.old, tail.index));
            }
        }
        if stable_counter.is_some() && has_physical_prefix {
            break;
        }
    }
    Ok(
        (stable_counter == Some(true) && has_physical_prefix).then(|| {
            let transfer_block = transfer.map_or(block, |id| &function.blocks[id.index()]);
            (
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
                            .get(tail.update)
                            .copied()
                            .unwrap_or(function.debug.source_span),
                        back_edge: transfer_block
                            .terminator_span
                            .unwrap_or(function.debug.source_span),
                    },
                },
                transfer,
            )
        }),
    )
}

fn counter_load(instruction: &Instruction, value: MirValue, index: LocalId) -> bool {
    matches!(instruction, Instruction::LoadLocal { dst, local } if *dst == value && *local == index)
}

struct Induction {
    opcode: Opcode,
    start: usize,
    update: usize,
    old: MirValue,
    old_in_tail: bool,
    index: LocalId,
    limit: LoopLimit,
    step: i8,
}

impl Induction {
    fn recognize(
        function: &MirFunction,
        block: &BasicBlock,
        uses: &[u8],
        literals: &[Option<(BuiltinType, i64)>],
        cond: MirValue,
    ) -> Option<Self> {
        let (instructions, comparison, negated) = condition(function, uses, block, cond)?;
        let (before_compare, operands) = instructions.split_last()?;
        let Instruction::Binary {
            dst,
            op,
            lhs: observed,
            rhs: bound,
        } = *before_compare
        else {
            return None;
        };
        let (limit_op, prefix) = operands.split_last()?;
        // Preserve != even when the step skips the limit.
        let predicate = match (op, negated) {
            (BinaryOp::Lt, false) => LoopPredicate::Less,
            (BinaryOp::Eq, true) => LoopPredicate::NotEqual,
            _ => return None,
        };
        if dst != comparison || limit_op.output() != Some(bound) {
            return None;
        }
        // Local forwarding can rewrite the compare's input and leave behind
        // an unused copy. Only remove that copy if it is part of this tail
        // and has no consumers of its own.
        let (prefix, reloaded, dead_copy) = match prefix {
            [prefix @ .., Instruction::LoadLocal { dst, local }] if *dst == observed => {
                (prefix, Some(*local), false)
            }
            [prefix @ .., Instruction::Move { dst, src }]
                if *src == observed && uses[dst.temp.index()] == 0 =>
            {
                (prefix, None, true)
            }
            _ => (prefix, None, false),
        };
        let [
            before_update @ ..,
            add,
            Instruction::StoreLocal {
                local: index,
                src: updated,
            },
        ] = prefix
        else {
            return None;
        };
        let update = before_update.len();
        let (sum, old, rhs, op) = match *add {
            Instruction::Binary { dst, op, lhs, rhs } => (dst, lhs, rhs, op),
            Instruction::Numeric {
                dst,
                operation,
                lhs,
                rhs: Some(rhs),
            } => (dst, lhs, rhs, BinaryOp::Numeric(operation)),
            _ => return None,
        };
        let (step_op, earlier, old_in_tail) = match before_update {
            [earlier @ .., step, old_load]
                if uses[old.temp.index()] == 1 && counter_load(old_load, old, *index) =>
            {
                (step, earlier, true)
            }
            [earlier @ .., step] => (step, earlier, false),
            [] => return None,
        };
        let (scalar, step) = match *step_op {
            Instruction::LoadConst { dst, .. } if dst == rhs => literals[dst.temp.index()]?,
            Instruction::Move { dst, src } if dst == rhs => literals[src.temp.index()]?,
            _ => return None,
        };
        let opcode = match (scalar, predicate) {
            (BuiltinType::I32, LoopPredicate::Less) => Opcode::ForLoopI32,
            (BuiltinType::I64, LoopPredicate::Less) => Opcode::ForLoopI64,
            (BuiltinType::I32, LoopPredicate::NotEqual) => Opcode::ForLoopNeI32,
            (BuiltinType::I64, LoopPredicate::NotEqual) => Opcode::ForLoopNeI64,
            _ => return None,
        };
        match op {
            BinaryOp::Add => {}
            BinaryOp::Numeric(operation)
                if operation.op == IntegerOp::CheckedAdd
                    && operation.input == scalar
                    && operation.rhs == Some(scalar) => {}
            _ => return None,
        }
        let limit = match *limit_op {
            Instruction::LoadLocal { local, .. }
                if local != *index
                    && matches!(function.local_type(local), Some(MirTy::Value(ty)) if *ty.kind() == TyKind::Builtin(scalar)) =>
            {
                LoopLimit::Local(local)
            }
            Instruction::Move { src, .. }
                if literals[src.temp.index()].is_some_and(|(ty, _)| ty == scalar) =>
            {
                // The exact literal's SSA slot stays live across the edge. It
                // cannot share mutable local storage or the counter slot.
                LoopLimit::Constant(src)
            }
            _ => return None,
        };
        let start = earlier.len();
        let sum_uses = if reloaded.is_some() {
            1
        } else {
            2 + u8::from(dead_copy)
        };
        if old == rhs
            || sum != *updated
            || reloaded.map_or(observed != sum, |local| local != *index)
            || ![rhs, old, sum, observed, bound]
                .into_iter()
                .all(|value| exact(function, value, scalar))
            || !matches!(function.local_type(*index), Some(MirTy::Value(ty)) if *ty.kind() == TyKind::Builtin(scalar))
            || !same_scope(block, start)
            || reloaded.is_some() && uses[observed.temp.index()] != 1
            || [(rhs, 1), (sum, sum_uses), (bound, 1)]
                .into_iter()
                .any(|(value, count)| uses[value.temp.index()] != count)
        {
            return None;
        }
        Some(Self {
            opcode,
            start,
            update,
            old,
            old_in_tail,
            index: *index,
            limit,
            step: i8::try_from(step).ok()?,
        })
    }
}
