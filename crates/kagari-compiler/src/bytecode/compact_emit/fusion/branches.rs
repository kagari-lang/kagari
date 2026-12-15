use super::{Comparison, LoopOperand, Tail, TailKind, literals::Literals, loops};
use crate::bytecode::compact_emit::{EmitError, check_cancel, layout::BlockLayout};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::operations::{BinaryOp, UnaryOp};
use kagari_mir::{
    function::{BasicBlock, MirFunction, MirTy},
    ids::BlockId,
    instruction::{Instruction, MirValue, Terminator},
};
use kagari_types::{scalar::BuiltinType, ty::TyKind};
use std::collections::HashSet;

type BranchPlan = (Vec<Option<Tail>>, Vec<bool>);

pub(super) fn select(
    function: &MirFunction,
    layout: &BlockLayout,
    uses: &[u8],
    literals: &Literals,
    pending: &mut Vec<loops::Candidate>,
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
    for (index, block) in layout.blocks(function) {
        check_cancel(cancel)?;
        if skipped[index] {
            continue;
        }
        if let Some(candidate) = loops::select(
            function,
            layout,
            uses,
            literals,
            &predecessors,
            index,
            cancel,
        )? {
            if matches!(
                candidate.tail.kind,
                TailKind::Loop {
                    index: LoopOperand::Value(_),
                    ..
                }
            ) {
                // The pending loop needs a register limit even if the ordinary
                // branch could encode it as a signed byte.
                tails[index] = branch(function, uses, None, block);
                pending.push(candidate);
            } else {
                tails[index] = Some(candidate.tail);
                if let Some(transfer) = candidate.transfer {
                    skipped[transfer.index()] = true;
                }
            }
            continue;
        }
        if let Some(first) = literal_test(function, layout, uses, literals, index, block) {
            let mut choices = HashSet::from([first.choice]);
            let mut cases = vec![(first.choice, first.yes)];
            let mut next = first.no;
            while predecessors[next.index()] == 1 && !skipped[next.index()] {
                check_cancel(cancel)?;
                let fallback = &function.blocks[next.index()];
                if !fallback.parameters.is_empty()
                    || fallback.terminator_scope != block.terminator_scope
                    || fallback.instructions.len() > 2
                    || !same_scope(fallback, 0)
                {
                    break;
                }
                let Some(test) =
                    literal_test(function, layout, uses, literals, next.index(), fallback)
                else {
                    break;
                };
                if test.selector != first.selector || !choices.insert(test.choice) {
                    break;
                }
                // The head keeps its ordinary prefix. A continuation can
                // disappear only when it defines no value needed elsewhere.
                match fallback.instructions.as_slice() {
                    [_] => {}
                    [Instruction::LoadConst { dst, .. }, _]
                        if *dst == test.literal && sole_use(uses, *dst) => {}
                    _ => break,
                }
                skipped[next.index()] = true;
                cases.push((test.choice, test.yes));
                next = test.no;
            }
            if cases.len() >= 2 {
                tails[index] = Some(Tail {
                    start: block.instructions.len() - 1,
                    kind: TailKind::Switch {
                        selector: first.selector,
                        cases,
                        default: next,
                    },
                });
                continue;
            }
        }
        tails[index] = branch(function, uses, Some(literals), block);
    }
    Ok((tails, skipped))
}

struct LiteralTest {
    selector: MirValue,
    choice: i32,
    literal: MirValue,
    yes: BlockId,
    no: BlockId,
}

fn literal_test(
    function: &MirFunction,
    layout: &BlockLayout,
    uses: &[u8],
    literals: &Literals,
    index: usize,
    block: &BasicBlock,
) -> Option<LiteralTest> {
    let &[
        ..,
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
    let &Terminator::Branch {
        cond,
        then_block: yes,
        else_block: no,
    } = block.terminator.as_ref()?
    else {
        return None;
    };
    let (BuiltinType::I32, choice) = literals.get(rhs)? else {
        return None;
    };
    (cond == dst
        && lhs != rhs
        && sole_use(uses, dst)
        && exact(function, lhs, BuiltinType::I32)
        && exact(function, dst, BuiltinType::Bool)
        && same_scope(block, block.instructions.len() - 1)
        && block.edge_arguments.iter().all(Vec::is_empty)
        && layout.forward(index, yes)
        && layout.forward(index, no))
    .then_some(LiteralTest {
        selector: lhs,
        choice: i32::try_from(choice).ok()?,
        literal: rhs,
        yes,
        no,
    })
}

/// Strip one private boolean negation while keeping branch polarity explicit.
/// Callers check scope over the entire selected tail.
pub(super) fn condition<'a>(
    function: &MirFunction,
    uses: &[u8],
    block: &'a BasicBlock,
    cond: MirValue,
) -> Option<(&'a [Instruction], MirValue, bool)> {
    if !sole_use(uses, cond) || !exact(function, cond, BuiltinType::Bool) {
        return None;
    }
    let all = block.instructions.as_slice();
    if let [
        prefix @ ..,
        Instruction::Unary {
            dst,
            op: UnaryOp::Not,
            operand,
        },
    ] = all
        && *dst == cond
        && sole_use(uses, *operand)
        && exact(function, *operand, BuiltinType::Bool)
    {
        return Some((prefix, *operand, true));
    }
    Some((all, cond, false))
}

fn branch(
    function: &MirFunction,
    uses: &[u8],
    literals: Option<&Literals>,
    block: &BasicBlock,
) -> Option<Tail> {
    let &Terminator::Branch { cond, .. } = block.terminator.as_ref()? else {
        return None;
    };
    let (instructions, test, negated) = condition(function, uses, block, cond)?;
    // A field read or floating comparison can still feed a branch on
    // `!test`. Keep its producer and reverse only the boolean test.
    let boolean = || {
        let start = instructions.len();
        (negated && same_scope(block, start)).then_some(Tail {
            start,
            kind: TailKind::Negated(test),
        })
    };
    let &[ref prefix @ .., Instruction::Binary { dst, op, lhs, rhs }] = instructions else {
        return boolean();
    };
    let mut start = prefix.len();
    if test != dst
        || !same_scope(block, start)
        || !exact(function, lhs, BuiltinType::I32)
        || !exact(function, rhs, BuiltinType::I32)
    {
        return boolean();
    }
    // Reorder only the evaluated operands. Complementing a strict comparison
    // is valid for these exact integers, not for unordered floating values.
    let (lhs, rhs, complement) = match op {
        BinaryOp::Eq | BinaryOp::Lt => (lhs, rhs, false),
        BinaryOp::NotEq | BinaryOp::Ge => (lhs, rhs, true),
        BinaryOp::Gt => (rhs, lhs, false),
        BinaryOp::Le => (rhs, lhs, true),
        _ => return boolean(),
    };
    let equality = matches!(op, BinaryOp::Eq | BinaryOp::NotEq);
    let operand = if !equality
        && let Some((BuiltinType::I32, value)) = literals.and_then(|facts| facts.get(rhs))
        && let Ok(imm) = i8::try_from(value)
    {
        Comparison::LessImmediate(imm)
    } else {
        let mut register = rhs;
        if let Some(&Instruction::Move { dst, src }) = prefix.last()
            && dst == rhs
            && sole_use(uses, rhs)
            && same_scope(block, start - 1)
            && exact(function, src, BuiltinType::I32)
        {
            start -= 1;
            register = src;
        }
        if equality {
            Comparison::Equal(register)
        } else {
            Comparison::Less(register)
        }
    };
    // The assembler targets the original false successor.
    Some(Tail {
        start,
        kind: TailKind::Compare {
            lhs,
            rhs: operand,
            invert: !(negated ^ complement),
        },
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
