use super::{
    LoopOperand, Tail, TailKind,
    branches::{condition, exact, same_scope},
    literals::Literals,
};
use crate::bytecode::compact_emit::{EmitError, check_cancel, layout::BlockLayout};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_exec::operations::{BinaryOp, LoopPredicate};
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    ids::{BlockId, LocalId},
    instruction::{Instruction, MirValue, Terminator},
};
use kagari_types::{integer::IntegerOp, scalar::BuiltinType, ty::TyKind};

pub(super) struct Candidate {
    pub(super) block: usize,
    pub(super) tail: Tail,
    pub(super) transfer: Option<BlockId>,
}

/// Match an induction tail with a direct back edge or an empty, uniquely
/// owned `continue` block. The prefix still executes before the checked update.
pub(super) fn select(
    function: &MirFunction,
    layout: &BlockLayout,
    uses: &[u8],
    literals: &Literals,
    incoming: &[u8],
    block_id: usize,
    cancel: &CancellationToken,
) -> Result<Option<Candidate>, EmitError> {
    let block = &function.blocks[block_id];
    let Some(&Terminator::Branch {
        cond, then_block, ..
    }) = block.terminator.as_ref()
    else {
        return Ok(None);
    };
    if BlockId::new(block_id) == function.entry {
        return Ok(None);
    }
    let (head, transfer) = if layout.forward(block_id, then_block) {
        let transfer = &function.blocks[then_block.index()];
        if incoming[then_block.index()] != 1
            || !transfer.parameters.is_empty()
            || !transfer.instructions.is_empty()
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
    let transfer_block = transfer.map_or(block, |id| &function.blocks[id.index()]);
    let header = &function.blocks[head.index()];
    let prefix = &block.instructions[..tail.start];
    if !tail.matches_counter(header, &transfer_block.edge_arguments[0], prefix, cancel)? {
        return Ok(None);
    }
    // Even different blocks can collapse onto the same word after coalescing
    // and fallthrough. ForLoop requires a strictly earlier physical target.
    let mut has_prefix = head.index() != block_id
        && (matches!(header.terminator, Some(Terminator::Branch { .. }))
            || header.instructions.first().is_some_and(emits_word));
    for instruction in prefix.iter().rev() {
        check_cancel(cancel)?;
        if has_prefix || emits_word(instruction) {
            has_prefix = true;
            break;
        }
    }
    Ok(has_prefix.then(|| Candidate {
        block: block_id,
        tail: Tail {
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
    }))
}

fn emits_word(instruction: &Instruction) -> bool {
    matches!(
        instruction,
        Instruction::Binary { .. }
            | Instruction::Numeric { .. }
            | Instruction::Unary { .. }
            | Instruction::Convert { .. }
            | Instruction::ReadAggregateField { .. }
            | Instruction::WriteAggregateField { .. }
            | Instruction::ReadAggregateIndex { .. }
            | Instruction::WriteAggregateIndex { .. }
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
    sum: MirValue,

    index: LoopOperand,
    limit: LoopOperand,
    step: i8,
}

impl Induction {
    fn matches_counter(
        &self,
        header: &BasicBlock,
        arguments: &[MirValue],
        prefix: &[Instruction],
        cancel: &CancellationToken,
    ) -> Result<bool, EmitError> {
        match self.index {
            LoopOperand::Value(old) => {
                // In verified SSA a header parameter used by the latch dominates
                // that use. Its own incoming value must be the tested sum.
                for (&parameter, &argument) in header.parameters.iter().zip(arguments) {
                    check_cancel(cancel)?;
                    if parameter == old {
                        return Ok(argument == self.sum);
                    }
                }
            }
            LoopOperand::Local(index) => {
                if !arguments.is_empty() {
                    return Ok(false);
                }
                if self.start < self.update {
                    return Ok(true); // The private counter load is part of the tail.
                }
                for instruction in prefix.iter().rev() {
                    check_cancel(cancel)?;
                    if matches!(instruction, Instruction::StoreLocal { local, .. } if *local == index)
                    {
                        return Ok(false);
                    }
                    if instruction.output() == Some(self.old) {
                        return Ok(counter_load(instruction, self.old, index));
                    }
                }
            }
        }
        Ok(false)
    }

    fn recognize(
        function: &MirFunction,
        block: &BasicBlock,
        uses: &[u8],
        literals: &Literals,
        cond: MirValue,
    ) -> Option<Self> {
        let (instructions, comparison, negated) = condition(function, uses, block, cond)?;
        let (compare, mut prefix) = instructions.split_last()?;
        let Instruction::Binary {
            dst,
            op,
            lhs: observed,
            rhs: bound,
        } = *compare
        else {
            return None;
        };
        // Preserve != even when the step skips the limit.
        let predicate = match (op, negated) {
            (BinaryOp::Lt, false) => LoopPredicate::Less,
            (BinaryOp::Eq, true) | (BinaryOp::NotEq, false) => LoopPredicate::NotEqual,
            _ => return None,
        };
        if dst != comparison {
            return None;
        }
        // Only strip private limit preparation inside the tail. A hoisted
        // definition is a register input, not part of the erased sequence.
        let mut limit_value = bound;
        while let [earlier @ .., Instruction::Move { dst, src }] = prefix
            && *dst == limit_value
            && uses[dst.temp.index()] == 1
        {
            limit_value = *src;
            prefix = earlier;
        }
        let local_limit = if let [earlier @ .., Instruction::LoadLocal { dst, local }] = prefix
            && *dst == limit_value
            && uses[dst.temp.index()] == 1
        {
            prefix = earlier;
            Some(*local)
        } else {
            None
        };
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
        let (prefix, store) = match prefix {
            [prefix @ .., Instruction::StoreLocal { local, src }] => (prefix, Some((*local, *src))),
            _ if reloaded.is_none() && !dead_copy => (prefix, None),
            _ => return None,
        };
        let (add, before_update) = prefix.split_last()?;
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
        let (scalar, step) = literals.get(rhs)?;
        let (index, old_in_tail) = if let Some((local, updated)) = store {
            if sum != updated
                || reloaded.is_some_and(|id| id != local)
                || !matches!(function.local_type(local), Some(MirTy::Value(ty)) if *ty.kind() == TyKind::Builtin(scalar))
            {
                return None;
            }
            let private = uses[old.temp.index()] == 1
                && before_update
                    .last()
                    .is_some_and(|load| counter_load(load, old, local));
            (LoopOperand::Local(local), private)
        } else {
            (LoopOperand::Value(old), false)
        };
        let start = update - usize::from(old_in_tail);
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
        let limit = match local_limit {
            Some(local)
                if !matches!(index, LoopOperand::Local(id) if id == local)
                    && matches!(function.local_type(local), Some(MirTy::Value(ty)) if *ty.kind() == TyKind::Builtin(scalar)) =>
            {
                LoopOperand::Local(local)
            }
            // The only remaining tail definitions are the counter values.
            // Any other verified SSA operand was evaluated before the update:
            // keep its snapshot live rather than rereading a possibly changed local.
            None if ![old, sum, observed].contains(&limit_value)
                && exact(function, limit_value, scalar) =>
            {
                LoopOperand::Value(limit_value)
            }
            _ => return None,
        };
        let sum_uses = if reloaded.is_some() {
            1
        } else {
            2 + u8::from(dead_copy)
        };
        if old == rhs
            || reloaded.is_none() && observed != sum
            || ![rhs, old, sum, observed, bound]
                .into_iter()
                .all(|value| exact(function, value, scalar))
            || !same_scope(block, start)
            || reloaded.is_some() && uses[observed.temp.index()] != 1
            || uses[sum.temp.index()] != sum_uses
        {
            return None;
        }
        Some(Self {
            opcode,
            start,
            update,
            old,
            sum,
            index,
            limit,
            step: i8::try_from(step).ok()?,
        })
    }
}
