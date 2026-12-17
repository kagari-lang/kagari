//! Fold a branch whose only work is choosing a value for a join.
//! Run after range proofs so both edges still contribute their bounds.

use super::{Incoming, check_cancel};
use cranelift_codegen::{
    cursor::{Cursor, FuncCursor},
    entity::SecondaryMap,
    ir::{
        Block, BlockCall, DataFlowGraph, Function, Inst, InstBuilder, InstructionData, Opcode,
        Value, ValueDef,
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
        let [Some(yes), Some(no)] = arms.map(|arm| transfer(func, arm)) else {
            continue;
        };
        let pool = &func.dfg.value_lists;
        if yes.block(pool) != no.block(pool) {
            continue;
        }
        let mut merge = Merge {
            branch,
            test: arg,
            arms,
            destination: yes,
            selection: None,
        };
        if merge.accepts(&func.dfg, no) {
            merges.push(merge);
        }
    }
    for merge in merges {
        check_cancel(cancel)?;
        merge.apply(func);
    }
    Ok(())
}

impl Merge {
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
            // Move constants with their existing SSA names. This keeps
            // aliases valid and never speculates loads or arithmetic.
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
            // brif accepts arbitrary nonzero words. Only forward a
            // comparison, whose result is already the canonical 0 or 1.
            let dfg = &cursor.func.dfg;
            let selected = if dfg.value_type(x) == dfg.value_type(self.test)
                && constant(dfg, x) == Some(1)
                && constant(dfg, y) == Some(0)
                && let ValueDef::Result(inst, 0) = dfg.value_def(self.test)
                && matches!(dfg.insts[inst].opcode(), Opcode::Icmp | Opcode::Fcmp)
            {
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

fn transfer(func: &Function, block: Block) -> Option<BlockCall> {
    if !func.layout.is_block_inserted(block)
        || func.layout.is_cold(block)
        || !func.dfg.block_params(block).is_empty()
    {
        return None;
    }
    for inst in func.layout.block_insts(block) {
        match func.dfg.insts[inst] {
            InstructionData::Jump { destination, .. } => return Some(destination),
            InstructionData::UnaryImm {
                opcode: Opcode::Iconst,
                ..
            } => {}
            _ => return None,
        }
    }
    None
}

fn constant(dfg: &DataFlowGraph, v: Value) -> Option<i64> {
    let ValueDef::Result(inst, 0) = dfg.value_def(v) else {
        return None;
    };
    match dfg.insts[inst] {
        InstructionData::UnaryImm {
            opcode: Opcode::Iconst,
            imm,
        } => Some(imm.bits()),
        _ => None,
    }
}
