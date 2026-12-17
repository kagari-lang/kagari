//! Fold a branch whose only work is choosing a value for a join.
//! Run after range proofs so both edges still contribute their bounds.

use super::{Incoming, check_cancel};
use cranelift_codegen::{
    Context,
    cursor::{Cursor, FuncCursor},
    entity::SecondaryMap,
    ir::{
        Block, BlockCall, DataFlowGraph, Function, Inst, InstBuilder, InstructionData, Opcode,
        Value, ValueDef, condcodes::IntCC,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;

struct Merge {
    branch: Inst,
    test: Value,
    arms: [Block; 2],
    destination: BlockCall,
    selection: Option<(usize, Value, Value)>,
}

pub(super) fn fold(
    func: &mut Function,
    incoming: &SecondaryMap<Block, Incoming>,
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    // Decide on the original edges. A collapsed nested branch must
    // not expose the same constants to another move in this pass.
    let mut merges = Vec::new();
    for (_, &edge) in incoming.iter() {
        let Incoming::Brif(branch, true) = edge else {
            continue;
        };
        check_cancel(cancel)?;
        // Earlier rewrites can thread a latch, invert the test or drop
        // one edge. Only accept two surviving exclusive successors.
        let InstructionData::Brif { arg, blocks, .. } = func.dfg.insts[branch] else {
            continue;
        };
        let arms = blocks.map(|call| call.block(&func.dfg.value_lists));
        if !arms
            .iter()
            .all(|&arm| matches!(incoming[arm], Incoming::Brif(inst,_) if inst==branch))
        {
            continue;
        }
        if let Some(merge) = Merge::new(func, branch, arg, arms, 0) {
            merges.push(merge);
        }
    }
    for merge in merges {
        check_cancel(cancel)?;
        merge.apply(func);
    }
    Ok(())
}

/// Once the e-graph removes dead projections, arms that used to build
/// complete managed words may only compute scalar codes. Visit children
/// first. A rewrite can remove incoming edges and replace jumps at a join,
/// but cannot add a predecessor to an exclusive brif successor.
pub(super) fn after_cleanup(context: &mut Context) -> bool {
    let func = &mut context.func;
    let mut changed = false;
    for &block in context.domtree.cfg_postorder() {
        let Some(branch) = func.layout.last_inst(block) else {
            continue;
        };
        let InstructionData::Brif { arg, blocks, .. } = func.dfg.insts[branch] else {
            continue;
        };
        let arms = blocks.map(|edge| edge.block(&func.dfg.value_lists));
        if arms[0] != arms[1]
            && arms.iter().all(|&arm| {
                context.domtree.idom(arm) == Some(block)
                    && context.cfg.pred_iter(arm).nth(1).is_none()
            })
            && let Some(merge) = Merge::new(func, branch, arg, arms, SCALAR_BUDGET)
        {
            merge.apply(func);
            changed = true;
        }
    }
    changed
}

// Bound the extra work on either path by one mask, test, widening,
// adjustment and selection. Nested folds pay again for all moved work.
const SCALAR_BUDGET: usize = 5;

impl Merge {
    fn new(
        func: &Function,
        branch: Inst,
        test: Value,
        arms: [Block; 2],
        budget: usize,
    ) -> Option<Self> {
        let [Some(yes), Some(no)] = arms.map(|arm| transfer(func, arm, budget)) else {
            return None;
        };
        let pool = &func.dfg.value_lists;
        if yes.block(pool) != no.block(pool) {
            return None;
        }
        let mut merge = Merge {
            branch,
            test,
            arms,
            destination: yes,
            selection: None,
        };
        merge.accepts(&func.dfg, no).then_some(merge)
    }

    // Charge one select against the removed conditional branch. Shared
    // arguments and equal constants don't consume this instruction budget.
    fn accepts(&mut self, dfg: &DataFlowGraph, other: BlockCall) -> bool {
        let pool = &dfg.value_lists;
        for (index, (x, y)) in self
            .destination
            .args(pool)
            .zip(other.args(pool))
            .enumerate()
        {
            let (Some(x), Some(y)) = (x.as_value(), y.as_value()) else {
                return false;
            };
            if x == y || constant(dfg, x).is_some_and(|k| constant(dfg, y) == Some(k)) {
                continue;
            }
            if self.selection.is_some() || !dfg.value_type(x).is_int() {
                return false;
            }
            self.selection = Some((index, x, y));
        }
        true
    }

    fn apply(self, func: &mut Function) {
        for arm in self.arms {
            // Keep SSA names and operand order. Only transfer() may
            // authorize unconditional evaluation of these instructions.
            while let Some(inst) = func.layout.first_inst(arm) {
                if func.dfg.insts[inst].opcode() == Opcode::Jump {
                    break;
                }
                func.layout.remove_inst(inst);
                func.layout.insert_inst(inst, self.branch);
            }
            func.layout.remove_block_and_insts(arm);
        }
        let mut destination = self.destination.deep_clone(&mut func.dfg.value_lists);
        if let Some((index, x, y)) = self.selection {
            let mut cursor = FuncCursor::new(func);
            cursor.goto_inst(self.branch);
            let dfg = &cursor.func.dfg;
            let selected = if let Some((input, mask, base)) = combine(dfg, self.test, x, y) {
                let ty = dfg.value_type(x);
                let from = dfg.value_type(input);
                let mask = cursor.ins().iconst(from, mask);
                let bits = cursor.ins().band(input, mask);
                let v = if ty.bits() > from.bits() {
                    cursor.ins().uextend(ty, bits)
                } else if ty.bits() < from.bits() {
                    cursor.ins().ireduce(ty, bits)
                } else {
                    bits
                };
                let offset = cursor.ins().iconst(ty, base);
                cursor.ins().iadd(v, offset)
            } else if dfg.value_type(x) == dfg.value_type(self.test)
                && constant(dfg, x) == Some(1)
                && constant(dfg, y) == Some(0)
                && let ValueDef::Result(inst, 0) = dfg.value_def(self.test)
                && matches!(dfg.insts[inst].opcode(), Opcode::Icmp | Opcode::Fcmp)
            {
                // Only comparison results are canonical here. A brif
                // by itself accepts any nonzero word.
                self.test
            } else {
                cursor.ins().select(self.test, x, y)
            };
            let mut indices = 0..;
            destination.update_args(&mut func.dfg.value_lists, |old| {
                if indices.next() == Some(index) {
                    selected.into()
                } else {
                    old
                }
            });
        }
        func.dfg.insts[self.branch] = InstructionData::Jump {
            opcode: Opcode::Jump,
            destination,
        };
    }
}

fn transfer(func: &Function, block: Block, mut budget: usize) -> Option<BlockCall> {
    if !func.layout.is_block_inserted(block)
        || func.layout.is_cold(block)
        || !func.dfg.block_params(block).is_empty()
    {
        return None;
    }
    // Bound movement of constants too. At most two immediate operands
    // per scalar operation and one additional constant result. The
    // earlier, non-cascading pass moves each constant at most once.
    let mut loaded = false;
    let limit = (budget != 0).then_some(3 * budget + 1);
    // An immutable snapshot can replace a constant operand even in
    // the first pass. Permit one word and its bank narrowing. A nested
    // fold charges the whole snapshot against the scalar budget.
    for (n, inst) in func.layout.block_insts(block).enumerate() {
        if limit.is_some_and(|limit| n > limit) {
            return None;
        }
        match func.dfg.insts[inst] {
            InstructionData::Jump { destination, .. } => return Some(destination),
            InstructionData::UnaryImm {
                opcode: Opcode::Iconst,
                ..
            } => {}
            InstructionData::Load {
                flags,
                opcode: Opcode::Load,
                ..
            } if !loaded => {
                loaded = true;
                let flags = func.dfg.mem_flags[flags];
                if !(flags.can_move() && flags.notrap() && flags.readonly())
                    || func.dfg.ctrl_typevar(inst).bits() != 64
                {
                    return None;
                }
                budget = if limit.is_some() {
                    budget.checked_sub(SCALAR_BUDGET - 1)?
                } else {
                    1
                };
            }
            _ if budget > 0
                && (limit.is_some() || func.dfg.insts[inst].opcode() == Opcode::Ireduce)
                && cheap_scalar(&func.dfg, inst) =>
            {
                budget -= 1
            }
            _ => return None,
        }
    }
    None
}

fn cheap_scalar(dfg: &DataFlowGraph, inst: Inst) -> bool {
    matches!(
        dfg.insts[inst].opcode(),
        Opcode::Iadd
            | Opcode::Isub
            | Opcode::Band
            | Opcode::Icmp
            | Opcode::Select
            | Opcode::Ireduce
            | Opcode::Uextend
    ) && dfg
        .inst_args(inst)
        .iter()
        .chain(dfg.inst_results(inst))
        .all(|&value| {
            let ty = dfg.value_type(value);
            ty.is_int() && ty.bits() <= 64
        })
}

fn constant(dfg: &DataFlowGraph, v: Value) -> Option<i64> {
    match result(dfg, v)? {
        InstructionData::UnaryImm {
            opcode: Opcode::Iconst,
            imm,
        } => Some(imm.bits()),
        _ => None,
    }
}

fn result(dfg: &DataFlowGraph, v: Value) -> Option<InstructionData> {
    let ValueDef::Result(inst, 0) = dfg.value_def(v) else {
        return None;
    };
    Some(dfg.insts[inst])
}

fn with_constant(dfg: &DataFlowGraph, v: Value, op: Opcode) -> Option<(Value, i64)> {
    let InstructionData::Binary {
        opcode,
        args: [x, k],
    } = result(dfg, v)?
    else {
        return None;
    };
    if opcode != op {
        return None;
    }
    Some((x, constant(dfg, k)?))
}

fn tested(dfg: &DataFlowGraph, v: Value) -> Option<(IntCC, Value, i64)> {
    let InstructionData::IntCompare {
        cond,
        args: [input, z],
        ..
    } = result(dfg, v)?
    else {
        return None;
    };
    if constant(dfg, z) != Some(0) {
        return None;
    }
    let (input, mask) = with_constant(dfg, input, Opcode::Band)?;
    ((mask as u64).is_power_of_two() && mask > 0).then_some((cond, input, mask))
}

// Recognize (input & mask) + base, including a widened predicate for
// the low bit. Restrict both expressions to the same SSA input.
fn projection(dfg: &DataFlowGraph, value: Value, input: Value) -> Option<(i64, i64)> {
    if let Some(k) = constant(dfg, value) {
        return Some((0, k));
    }
    let (bits, base) = with_constant(dfg, value, Opcode::Iadd).unwrap_or((value, 0));
    let bits = match result(dfg, bits)? {
        InstructionData::Unary {
            opcode: Opcode::Uextend,
            arg,
        } => arg,
        _ => bits,
    };
    let (x, mask) = if let Some((IntCC::NotEqual, x, 1)) = tested(dfg, bits) {
        (x, 1)
    } else {
        with_constant(dfg, bits, Opcode::Band)?
    };
    (x == input).then_some((mask, base))
}

// Testing a disjoint bit chooses between two offsets. If setting
// that bit adds exactly its weight, OR it into the common mask.
// The addition has the same modular CLIF width as the selected arms.
// This never replaces a checked operation or assumes brif means 1.
fn combine(dfg: &DataFlowGraph, test: Value, x: Value, y: Value) -> Option<(Value, i64, i64)> {
    let (cond, input, bit) = tested(dfg, test)?;
    let ty = dfg.value_type(x);
    let from = dfg.value_type(input);
    if !ty.is_int() || ty.bits() > 64 || !from.is_int() || from.bits() > 64 {
        return None;
    }
    let (a, b) = match cond {
        IntCC::Equal => (x, y),
        IntCC::NotEqual => (y, x),
        _ => return None,
    };
    let (lo, base) = projection(dfg, a, input)?;
    let (hi, other) = projection(dfg, b, input)?;
    (lo == hi && lo & bit == 0 && other.wrapping_sub(base) == bit).then_some((
        input,
        lo | bit,
        base,
    ))
}
