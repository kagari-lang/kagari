//! Place invariant loads and invariant branches at guaranteed loop entries.
//! A later collection can reuse an address even in the same compiled body.

#[cfg(test)]
mod tests;

use cranelift_codegen::{
    Context,
    entity::SecondaryMap,
    ir::{Block, BlockCall, Inst, InstructionData, Opcode, ValueDef},
    loop_analysis::Loop,
};
use kagari_exec::jit::NativeEffect;
use std::mem;

pub(super) struct Load {
    pub(super) inst: Inst,
    /// An immutable field or extent also survives stores through aliases.
    pub(super) stable: bool,
    /// Earliest block with a proof of the receiver's exact carrier.
    /// Independently require its actual address to dominate the move.
    pub(super) admitted: Option<Block>,
}

/// Only a call-free loop preserves the receiver's lifetime. Its header
/// executes on entry. Later loads additionally need a receiver known
/// valid before the loop and must run on every ordinary path through it.
pub(super) fn place(context: &mut Context, loads: &[Load]) {
    if loads.is_empty() {
        return;
    }
    let facts = loop_facts(context);
    // A moved reference can be the receiver of the next load.
    for load in loads {
        if let Some(edge) = load.placement(context, &facts) {
            context.func.layout.remove_inst(load.inst);
            context.func.layout.insert_inst(load.inst, edge);
        }
    }
}

#[derive(Clone, Copy)]
struct LoopFacts {
    effect: NativeEffect,
    // Common dominator of backedge sources and ordinary exit sources.
    required: Option<Block>,
}

impl LoopFacts {
    fn include(&mut self, context: &Context, block: Block) {
        let dom = &context.domtree;
        let mut common = self.required.unwrap_or(block);
        while !dom.block_dominates(common, block) {
            common = dom.idom(common).expect("reachable blocks share entry");
        }
        self.required = Some(common);
    }
}

// Classify the emitted loop, including nested loops, after expansion
// and scalar replacement. A surviving call can end an object's lifetime.
// Every physical store is a possible alias of a mutable field.
fn loop_facts(context: &Context) -> SecondaryMap<Loop, LoopFacts> {
    let func = &context.func;
    let loops = &context.loop_analysis;
    let mut facts = SecondaryMap::with_default(LoopFacts {
        effect: NativeEffect::Local,
        required: None,
    });
    for &block in context.domtree.cfg_rpo() {
        let Some(mut lp) = loops.innermost_loop(block) else {
            continue;
        };
        // A successful early return can avoid even an admitted, stable
        // load. Cold failure edges affect profitability only. Safety still
        // requires the receiver proof and the effect checks on all paths.
        for next in context.cfg.succ_iter(block) {
            let mut current = lp;
            loop {
                if next == loops.loop_header(current) {
                    facts[current].include(context, block);
                    break;
                }
                if func.layout.is_cold(next) || loops.is_in_loop(next, current) {
                    break;
                }
                facts[current].include(context, block);
                let Some(parent) = loops.loop_parent(current) else {
                    break;
                };
                current = parent;
            }
        }
        let mut effect = facts[lp].effect;
        if effect == NativeEffect::Runtime {
            continue;
        }
        for inst in func.layout.block_insts(block) {
            let op = func.dfg.insts[inst].opcode();
            if op.is_call() || op.other_side_effects() {
                effect = NativeEffect::Runtime;
                break;
            }
            if op.can_store() {
                effect = NativeEffect::Store;
            }
        }
        while effect > facts[lp].effect {
            facts[lp].effect = effect;
            let Some(parent) = loops.loop_parent(lp) else {
                break;
            };
            lp = parent;
        }
    }
    facts
}

impl Load {
    fn placement(&self, context: &Context, facts: &SecondaryMap<Loop, LoopFacts>) -> Option<Inst> {
        let func = &context.func;
        let dom = &context.domtree;
        let loops = &context.loop_analysis;
        let block = func.layout.inst_block(self.inst)?;
        let lp = loops.innermost_loop(block)?;
        match facts[lp].effect {
            NativeEffect::Local => {}
            NativeEffect::Store if self.stable => {}
            NativeEffect::Store | NativeEffect::Runtime => return None,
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
            if !dom.block_dominates(block, facts[lp].required?) {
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
