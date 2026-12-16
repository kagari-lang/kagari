//! Compute shadow slots at the original call continuation. A pending
//! call has already transferred the entire window. A local can have
//! different reaching definitions on different incoming edges.
use super::{ProjectionError, VerifiedFlow, check};
use crate::{
    verify::operands::{Operation, Outgoing, Slot},
    word::{DecodedInstruction, Opcode},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    JitBlock, JitInstruction,
    roots::{Run, SuspendedRoots},
};
use std::{collections::VecDeque, sync::Arc};

fn root(slot: Slot) -> Option<usize> {
    match slot {
        Slot::Root(i) => Some(i as usize),
        Slot::Scalar(_) => None,
    }
}

fn reads(op: &Operation) -> impl Iterator<Item = usize> {
    // Staging reads the source at the move. A local array run reads
    // its source declarations at the constructor itself.
    let range = match &op.outgoing {
        Outgoing::LocalRefs(range) => range.clone(),
        _ => 0..0,
    };
    op.reads
        .into_iter()
        .flatten()
        .filter_map(root)
        .chain(range.map(usize::from))
}

fn writes(op: &Operation) -> impl Iterator<Item = usize> {
    [op.write, op.temporary]
        .into_iter()
        .flatten()
        .filter_map(root)
}

#[derive(Clone, Copy, Default)]
struct Lane {
    input: u64,
    killed: u64,
}

#[derive(Default)]
struct Block {
    predecessors: Vec<usize>,
    queued: bool,
}

/// Summarize each block once. Propagate one word at a time so loop
/// convergence never rescans a long block or unrelated root words.
fn solve(
    flow: &VerifiedFlow,
    width: usize,
    cancel: &CancellationToken,
) -> Result<Vec<Lane>, ProjectionError> {
    let mut states = vec![Lane::default(); width * flow.len()];
    let mut blocks: Vec<_> = (0..flow.len()).map(|_| Block::default()).collect();
    for (id, lanes) in states.chunks_exact_mut(width).enumerate() {
        for &next in flow.successors(id) {
            check(cancel)?;
            blocks[next as usize].predecessors.push(id);
        }
        for ordinal in flow.operations(id) {
            check(cancel)?;
            let op = &flow.operands.operations[ordinal];
            for slot in reads(op) {
                let lane = &mut lanes[slot / 64];
                lane.input |= (1 << (slot % 64)) & !lane.killed;
            }
            for slot in writes(op) {
                lanes[slot / 64].killed |= 1 << (slot % 64);
            }
        }
    }
    let mut pending = VecDeque::new();
    for word in 0..width {
        for id in (0..blocks.len()).rev() {
            check(cancel)?;
            if states[id * width + word].input != 0 {
                blocks[id].queued = true;
                pending.push_back(id);
            }
        }
        while let Some(id) = pending.pop_front() {
            check(cancel)?;
            blocks[id].queued = false;
            let input = states[id * width + word].input;
            for i in 0..blocks[id].predecessors.len() {
                check(cancel)?;
                let from = blocks[id].predecessors[i];
                let lane = &mut states[from * width + word];
                let added = input & !lane.killed & !lane.input;
                if added != 0 {
                    lane.input |= added;
                    if !blocks[from].queued {
                        blocks[from].queued = true;
                        pending.push_back(from);
                    }
                }
            }
        }
    }
    Ok(states)
}

/// Record only changed lanes in descending PC order. Adjacent calls
/// in a wide frame share all unchanged declarations.
#[derive(Default)]
struct Snapshot {
    live: u64,
    dirty: bool,
    runs: Vec<Run>,
}

fn change(lanes: &mut [Snapshot], dirty: &mut Vec<usize>, slot: usize, set: bool) {
    let index = slot / 64;
    let lane = &mut lanes[index];
    if !lane.dirty {
        lane.dirty = true;
        dirty.push(index);
    }
    let bit = 1 << (slot % 64);
    if set {
        lane.live |= bit;
    } else {
        lane.live &= !bit;
    }
}

pub(in crate::native) fn derive(
    flow: &VerifiedFlow,
    code: &[DecodedInstruction],
    blocks: &[JitBlock],
    locals: usize,
    cancel: &CancellationToken,
) -> Result<Option<Arc<SuspendedRoots>>, ProjectionError> {
    if locals == 0
        || !blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .any(|op| matches!(op, JitInstruction::Direct(_) | JitInstruction::Dispatch(_)))
    {
        return Ok(None);
    }
    let width = locals.div_ceil(64);
    let states = solve(flow, width, cancel)?;
    let mut lanes: Vec<_> = (0..width).map(|_| Snapshot::default()).collect();
    let mut dirty = Vec::with_capacity(width);
    for id in (0..flow.len()).rev() {
        check(cancel)?;
        dirty.clear();
        for (index, lane) in lanes.iter_mut().enumerate() {
            lane.live = 0;
            lane.dirty = true;
            dirty.push(index);
        }
        for &next in flow.successors(id) {
            check(cancel)?;
            let start = next as usize * width;
            for (lane, state) in lanes.iter_mut().zip(&states[start..]) {
                lane.live |= state.input;
            }
        }
        for ordinal in flow.operations(id).rev() {
            check(cancel)?;
            let op = &flow.operands.operations[ordinal];
            for slot in writes(op) {
                change(&mut lanes, &mut dirty, slot, false);
            }
            let instruction = &code[ordinal];
            if matches!(instruction.opcode, Opcode::CallDirect | Opcode::CallClosure) {
                // Old destinations are dead. Last-use receivers and
                // arguments still matter for earlier calls.
                for index in dirty.drain(..) {
                    let lane = &mut lanes[index];
                    lane.dirty = false;
                    if lane.runs.last().map_or(0, |r| r.live) != lane.live {
                        lane.runs.push(Run {
                            through: instruction.start_pc as u32,
                            live: lane.live,
                        });
                    }
                }
            }
            for slot in reads(op) {
                change(&mut lanes, &mut dirty, slot, true);
            }
        }
    }
    let lanes = lanes
        .into_iter()
        .map(|mut lane| {
            lane.runs.reverse();
            lane.runs.into_boxed_slice()
        })
        .collect();
    Ok(Some(Arc::new(SuspendedRoots { lanes })))
}
