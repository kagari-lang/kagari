use super::{CompareRhs, Tail, TailKind, loops};
use crate::bytecode::compact_emit::{EmitError, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::operations::BinaryOp;
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    ids::BlockId,
    instruction::{Constant, Instruction, MirValue, Terminator},
};
use kagari_types::{scalar::BuiltinType, ty::TyKind};
use std::collections::HashSet;

type BranchPlan = (Vec<Option<Tail>>, Vec<bool>);

pub(super) fn select(
    function: &MirFunction,
    uses: &[u8],
    literals: &[Option<(BuiltinType, i64)>],
    cancel: &CancellationToken,
) -> Result<BranchPlan, EmitError> {
    let mut predecessors = vec![0u8; function.blocks.len()];
    for block in &function.blocks {
        check_cancel(cancel)?;
        for successor in block
            .terminator
            .as_ref()
            .expect("sealed terminator")
            .successors()
        {
            let count = &mut predecessors[successor.index()];
            *count = (*count + 1).min(2);
        }
    }
    let mut tails = (0..function.blocks.len()).map(|_| None).collect::<Vec<_>>();
    let mut skipped = vec![false; function.blocks.len()];
    for (index, block) in function.emission_order() {
        check_cancel(cancel)?;
        if skipped[index] {
            continue;
        }
        if let Some((tail, transfer)) =
            loops::select(function, uses, literals, &predecessors, index, cancel)?
        {
            tails[index] = Some(tail);
            if let Some(transfer) = transfer {
                skipped[transfer.index()] = true;
            }
            continue;
        }
        if let Some(first) = literal_test(function, uses, index, block) {
            let mut choices = HashSet::from([first.choice]);
            let mut cases = vec![(first.choice, first.yes)];
            let mut next = first.no;
            while predecessors[next.index()] == 1 && !skipped[next.index()] {
                check_cancel(cancel)?;
                let fallback = &function.blocks[next.index()];
                // No external entry, block arguments, or work other than the test.
                if !fallback.parameters.is_empty()
                    || fallback.instructions.len() != 2
                    || fallback.terminator_scope != block.terminator_scope
                {
                    break;
                }
                let Some(test) = literal_test(function, uses, next.index(), fallback) else {
                    break;
                };
                if test.selector != first.selector || !choices.insert(test.choice) {
                    break;
                }
                skipped[next.index()] = true;
                cases.push((test.choice, test.yes));
                next = test.no;
            }
            if cases.len() >= 2 {
                tails[index] = Some(Tail {
                    start: block.instructions.len() - 2,
                    kind: TailKind::Switch {
                        selector: first.selector,
                        cases,
                        default: next,
                    },
                });
                continue;
            }
        }
        tails[index] = compare(function, uses, block);
    }
    Ok((tails, skipped))
}

struct LiteralTest {
    selector: MirValue,
    choice: i32,
    yes: BlockId,
    no: BlockId,
}

fn literal_test(
    function: &MirFunction,
    uses: &[u8],
    index: usize,
    block: &BasicBlock,
) -> Option<LiteralTest> {
    let [
        ..,
        Instruction::LoadConst {
            dst: literal,
            constant: Constant::I32(choice),
        },
        Instruction::Binary {
            dst,
            op: BinaryOp::Eq,
            lhs,
            rhs,
        },
    ] = block.instructions.as_slice()
    else {
        return None;
    };
    let (
        &Terminator::Branch {
            cond,
            then_block: yes,
            else_block: no,
        },
        len,
    ) = (block.terminator.as_ref()?, block.instructions.len())
    else {
        return None;
    };
    (cond == *dst
        && lhs != literal
        && rhs == literal
        && sole_use(uses, *dst)
        && sole_use(uses, *literal)
        && exact(function, *lhs, BuiltinType::I32)
        && exact(function, *rhs, BuiltinType::I32)
        && exact(function, *dst, BuiltinType::Bool)
        && same_scope(block, len - 2)
        && block.edge_arguments.iter().all(Vec::is_empty)
        && forward(function, index, yes)
        && forward(function, index, no))
    .then_some(LiteralTest {
        selector: *lhs,
        choice: *choice,
        yes,
        no,
    })
}

fn compare(function: &MirFunction, uses: &[u8], block: &BasicBlock) -> Option<Tail> {
    let &Terminator::Branch { cond, .. } = block.terminator.as_ref()? else {
        return None;
    };
    let &[.., Instruction::Binary { dst, op, lhs, rhs }] = block.instructions.as_slice() else {
        return None;
    };
    let (lhs, rhs) = match op {
        BinaryOp::Lt => (lhs, rhs),
        BinaryOp::Gt => (rhs, lhs),
        _ => return None,
    };
    let mut start = block.instructions.len() - 1;
    if cond != dst
        || !sole_use(uses, dst)
        || !same_scope(block, start)
        || !exact(function, dst, BuiltinType::Bool)
        || !exact(function, lhs, BuiltinType::I32)
        || !exact(function, rhs, BuiltinType::I32)
    {
        return None;
    }
    let mut operand = CompareRhs::Value(rhs);
    if let [
        ..,
        Instruction::LoadConst {
            dst: literal,
            constant: Constant::I32(value),
        },
        _,
    ] = block.instructions.as_slice()
        && *literal == rhs
        && rhs != lhs
        && sole_use(uses, rhs)
        && same_scope(block, start - 1)
        && let Ok(imm) = i8::try_from(*value)
    {
        start -= 1;
        operand = CompareRhs::Immediate(imm);
    }
    Some(Tail {
        start,
        kind: TailKind::Compare { lhs, rhs: operand },
    })
}

fn sole_use(uses: &[u8], value: MirValue) -> bool {
    uses[value.temp.index()] == 1
}

pub(super) fn exact(function: &MirFunction, value: MirValue, builtin: BuiltinType) -> bool {
    matches!(function.temp_type(value.temp), Some(MirTy::Value(ty)) if *ty.kind() == TyKind::Builtin(builtin))
}

pub(super) fn same_scope(block: &BasicBlock, start: usize) -> bool {
    block.instruction_scopes.get(start..).is_some_and(|scopes| {
        scopes
            .iter()
            .all(|&scope| Some(scope) == block.terminator_scope)
    })
}

pub(super) fn forward(function: &MirFunction, from: usize, target: BlockId) -> bool {
    target != function.entry && (from == function.entry.index() || target.index() > from)
}
