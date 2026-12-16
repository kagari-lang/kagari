//! Place verified stable loads without claiming function-wide immutability.
//! A later collection can reuse an address even in the same compiled body.

use cranelift_codegen::{
    Context,
    entity::SecondaryMap,
    ir::{Inst, InstructionData, ValueDef},
};

/// Move header loads to an unconditional entry edge only. The original
/// operation must execute on that edge, including on a zero-trip path.
/// An invariant receiver and the absence of calls in the loop preserve
/// its lifetime. Writes to other fields or array elements cannot alias it.
pub(super) fn place(context: &mut Context, loads: &[Inst]) {
    if loads.is_empty() {
        return;
    }
    let func = &mut context.func;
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

    // Emission order within each header lets a moved reference become
    // the receiver of the next load, without retaining an interior pointer.
    for &load in loads {
        let Some(header) = func.layout.inst_block(load) else {
            continue;
        };
        let Some(lp) = loops.is_loop_header(header) else {
            continue;
        };
        if calls[lp] {
            continue;
        }
        let Some(edge) = dom.idom(header).and_then(|b| func.layout.last_inst(b)) else {
            continue;
        };
        let InstructionData::Jump { destination, .. } = func.dfg.insts[edge] else {
            continue;
        };
        if destination.block(&func.dfg.value_lists) != header {
            continue;
        }
        let base = func.dfg.inst_args(load)[0];
        let invariant = match func.dfg.value_def(base) {
            ValueDef::Result(inst, _) => dom.dominates(inst, edge, &func.layout),
            ValueDef::Param(block, _) => dom.dominates(block, edge, &func.layout),
            ValueDef::Union(..) => false,
        };
        if invariant {
            func.layout.remove_inst(load);
            func.layout.insert_inst(load, edge);
        }
    }
}
