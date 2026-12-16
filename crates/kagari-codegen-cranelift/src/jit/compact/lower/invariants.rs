//! Place verified stable loads without claiming function-wide immutability.
//! A later collection can reuse an address even in the same compiled body.

#[cfg(test)]
mod tests;

use cranelift_codegen::{
    Context,
    entity::SecondaryMap,
    ir::{Block, Inst, InstructionData, ValueDef},
    loop_analysis::Loop,
};

pub(super) struct Load {
    pub(super) inst: Inst,
    /// Earliest block with a proof of the receiver's exact carrier.
    /// Independently require its actual address to dominate the move.
    pub(super) admitted: Option<Block>,
}

/// Only a call-free loop preserves the receiver's lifetime. Its header
/// executes on entry. Later loads additionally need a receiver known
/// valid before the loop and must participate in every full iteration.
pub(super) fn place(context: &mut Context, loads: &[Load]) {
    if loads.is_empty() {
        return;
    }
    let calls = loops_with_calls(context);
    // A moved reference can be the receiver of the next load.
    for load in loads {
        if let Some(edge) = load.placement(context, &calls) {
            context.func.layout.remove_inst(load.inst);
            context.func.layout.insert_inst(load.inst, edge);
        }
    }
}

fn loops_with_calls(context: &Context) -> SecondaryMap<Loop, bool> {
    let func = &context.func;
    let loops = &context.loop_analysis;
    let dom = &context.domtree;
    let mut calls = SecondaryMap::new();
    for &block in dom.cfg_rpo() {
        let Some(mut lp) = loops.innermost_loop(block) else {
            continue;
        };
        if calls[lp]
            || !func
                .layout
                .block_insts(block)
                .any(|i| func.dfg.insts[i].opcode().is_call())
        {
            continue;
        }
        while !calls[lp] {
            calls[lp] = true;
            let Some(parent) = loops.loop_parent(lp) else {
                break;
            };
            lp = parent;
        }
    }
    calls
}

impl Load {
    fn placement(&self, context: &Context, calls: &SecondaryMap<Loop, bool>) -> Option<Inst> {
        let func = &context.func;
        let dom = &context.domtree;
        let loops = &context.loop_analysis;
        let block = func.layout.inst_block(self.inst)?;
        let lp = loops.innermost_loop(block)?;
        if calls[lp] {
            return None;
        }
        let header = loops.loop_header(lp);
        let entry = dom.idom(header)?;
        let edge = func.layout.last_inst(entry)?;
        let InstructionData::Jump { destination, .. } = func.dfg.insts[edge] else {
            return None;
        };
        if destination.block(&func.dfg.value_lists) != header {
            return None;
        }
        if block != header {
            // An enum payload can share its bits with a tagged word.
            // Pointer dominance alone would bypass the discriminator.
            let at = self.admitted?;
            if !dom.is_reachable(at) || !dom.block_dominates(at, entry) {
                return None;
            }
            let mut back = context.cfg.pred_iter(header).filter(|p| p.block != entry);
            let latch = back.next()?.block;
            if back.next().is_some() || !dom.block_dominates(block, latch) {
                return None;
            }
        }
        let base = func.dfg.inst_args(self.inst)[0];
        let invariant = match func.dfg.value_def(base) {
            ValueDef::Result(inst, _) => dom.dominates(inst, edge, &func.layout),
            ValueDef::Param(block, _) => dom.dominates(block, edge, &func.layout),
            ValueDef::Union(..) => false,
        };
        invariant.then_some(edge)
    }
}
