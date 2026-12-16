//! Place stable loads and invariant branches at guaranteed loop entries.
//! A later collection can reuse an address even in the same compiled body.

#[cfg(test)]
mod tests;

use cranelift_codegen::{
    Context,
    entity::SecondaryMap,
    ir::{Block, BlockCall, Inst, InstructionData, Opcode, ValueDef},
    loop_analysis::Loop,
};
use std::mem;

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
        let (entry, edge, _) = entry_jump(context, header)?;
        if block != header {
            // An enum payload can share its bits with a tagged word.
            // Pointer dominance alone would bypass the discriminator.
            let at = self.admitted?;
            if !dom.is_reachable(at) || !dom.block_dominates(at, entry) {
                return None;
            }
            if !dom.block_dominates(block, latch(context, header, entry)?) {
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

fn entry_jump(context: &Context, header: Block) -> Option<(Block, Inst, BlockCall)> {
    let entry = context.domtree.idom(header)?;
    let edge = context.func.layout.last_inst(entry)?;
    let dfg = &context.func.dfg;
    let InstructionData::Jump { destination, .. } = dfg.insts[edge] else {
        return None;
    };
    (destination.block(&dfg.value_lists) == header).then_some((entry, edge, destination))
}

fn latch(context: &Context, header: Block, entry: Block) -> Option<Block> {
    let mut back = context.cfg.pred_iter(header).filter(|p| p.block != entry);
    let latch = back.next()?.block;
    (back.next().is_none() && context.domtree.block_dominates(header, latch)).then_some(latch)
}

#[derive(Clone, Copy)]
struct Branch {
    jump: Inst,
    test: Inst,
    body: Block,
    arm: usize,
    initial: BlockCall,
}

fn branch(context: &Context, header: Block) -> Option<Branch> {
    let func = &context.func;
    let test = func.layout.first_inst(header)?;
    let InstructionData::Brif { blocks, .. } = func.dfg.insts[test] else {
        return None;
    };
    let (entry, jump, initial) = entry_jump(context, header)?;
    let back = latch(context, header, entry)?;
    let targets = blocks.map(|edge| edge.block(&func.dfg.value_lists));
    if targets[0] == targets[1] {
        return None;
    }
    let arm = targets
        .iter()
        .position(|&b| context.domtree.block_dominates(b, back))?;
    let body = targets[arm];
    // All paths into the body pass the test. A failing edge cannot
    // reach another iteration without reentering through the preheader.
    if context.cfg.pred_iter(body).nth(1).is_some() {
        return None;
    }
    Some(Branch {
        jump,
        test,
        body,
        arm,
        initial,
    })
}

/// After scalar LICM a loop header can be just an invariant test.
/// Swap its branch with the entry jump. Leave the iteration parameters
/// on the header and preserve both edge argument lists and origins.
pub(super) fn move_guards(context: &mut Context) {
    let mut candidates = SecondaryMap::new();
    for &header in context.domtree.cfg_rpo() {
        if let Some(guard) = branch(context, header) {
            candidates[header] = Some(guard);
        }
    }
    if candidates.is_empty() {
        return;
    }

    // The test, its exit and any join reachable without the body must
    // be independent of iteration parameters. Include outgoing arguments.
    let dfg = &context.func.dfg;
    for &block in context.domtree.cfg_rpo() {
        for inst in context.func.layout.block_insts(block) {
            for value in dfg.inst_values(inst) {
                if let ValueDef::Param(header, _) = dfg.value_def(value)
                    && let Some(guard) = &candidates[header]
                    && !context.domtree.block_dominates(guard.body, block)
                {
                    candidates[header] = None;
                }
            }
        }
    }

    let func = &mut context.func;
    let mut changed = false;
    for guard in candidates.values().flatten() {
        let InstructionData::Brif {
            opcode,
            arg,
            mut blocks,
        } = func.dfg.insts[guard.test]
        else {
            unreachable!("disjoint entry and test")
        };
        let destination = mem::replace(&mut blocks[guard.arm], guard.initial);
        func.dfg.insts[guard.jump] = InstructionData::Brif {
            opcode,
            arg,
            blocks,
        };
        func.dfg.insts[guard.test] = InstructionData::Jump {
            opcode: Opcode::Jump,
            destination,
        };
        let loc = func.srcloc(guard.jump);
        func.set_srcloc(guard.jump, func.srcloc(guard.test));
        func.set_srcloc(guard.test, loc);
        changed = true;
    }
    if changed {
        context.flowgraph();
    }
}
