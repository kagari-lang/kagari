use super::{
    Budget, ParkKind, ParkLiveness, VerifyError, charge,
    flow::{Cfg, Control, Step},
    origins::Watches,
};
use crate::compact::word::{DecodedInstruction, Opcode};
use std::{collections::VecDeque, mem::size_of, ops::Range};

const MAX_LIVE_STATE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct Block {
    predecessors: Vec<usize>,
    // Program demand followed by Watch demand (the latter only if watches exist).
    live_out: Box<[u64]>,
    parks: Range<usize>,
    back_target: bool,
    queued: bool,
}

pub(super) fn derive(
    ref_count: usize,
    entry_pc: usize,
    decoded: &[DecodedInstruction],
    steps: &[Step],
    flow: &Cfg,
    watches: &Watches,
    budget: &mut Budget<'_>,
) -> Result<Box<[ParkLiveness]>, VerifyError> {
    let width = ref_count.div_ceil(64);
    let watch_width = if watches.is_empty() { 0 } else { width };
    let mut blocks: Vec<Block> = (0..flow.block_count()).map(|_| Block::default()).collect();
    for (_, range, _) in flow.blocks() {
        budget.work(1)?;
        if let Control::BackEdge { target, .. } = steps[range.end - 1].control {
            blocks[flow.block_index(target)].back_target = true;
        }
    }
    let mut parks = collect_parks(
        [width, watch_width],
        entry_pc,
        decoded,
        flow,
        &mut blocks,
        budget,
    )?;
    if width == 0 {
        return Ok(parks.into_boxed_slice());
    }

    let state_words = width + watch_width;
    let state_bytes = state_words * size_of::<u64>();
    let mut bytes_left = MAX_LIVE_STATE_BYTES - state_bytes;
    let mut pending = VecDeque::new();
    for (id, range) in flow.reachable() {
        budget.work(1 + state_words)?;
        charge(
            &mut bytes_left,
            state_bytes,
            "park liveness state per function",
        )?;
        blocks[id].live_out = vec![0; state_words].into_boxed_slice();
        blocks[id].queued = true;
        pending.push_front(id);
        for successor in steps[range.end - 1].control.successors(range.end) {
            budget.work(1)?;
            blocks[flow.block_index(successor)].predecessors.push(id);
        }
    }
    let mut live = vec![0; state_words];
    while let Some(id) = pending.pop_front() {
        let block = &mut blocks[id];
        block.queued = false;
        budget.work(state_words)?;
        live.copy_from_slice(&block.live_out);
        let range = flow.range(id);
        visit_block(
            &steps[range.clone()],
            &decoded[range],
            &mut [],
            &mut live,
            ref_count,
            watches,
            budget,
        )?;
        // Both demand sets grow independently at joins. Subtract program demand
        // from Watch demand only when taking a snapshot, not during propagation.
        for index in 0..blocks[id].predecessors.len() {
            let predecessor = blocks[id].predecessors[index];
            let block = &mut blocks[predecessor];
            budget.work(state_words)?;
            if union(&mut block.live_out, &live) && !block.queued {
                block.queued = true;
                pending.push_back(predecessor);
            }
        }
    }
    for (id, range) in flow.reachable() {
        let block = &blocks[id];
        if !block.parks.is_empty() {
            budget.work(state_words)?;
            live.copy_from_slice(&block.live_out);
            visit_block(
                &steps[range.clone()],
                &decoded[range],
                &mut parks[block.parks.clone()],
                &mut live,
                ref_count,
                watches,
                budget,
            )?;
        }
    }
    Ok(parks.into_boxed_slice())
}

fn collect_parks(
    widths: [usize; 2],
    entry_pc: usize,
    decoded: &[DecodedInstruction],
    flow: &Cfg,
    blocks: &mut [Block],
    budget: &mut Budget<'_>,
) -> Result<Vec<ParkLiveness>, VerifyError> {
    let mut parks = Vec::new();
    for (id, range, _) in flow.blocks() {
        let block = &mut blocks[id];
        let start = parks.len();
        for index in range.clone() {
            budget.work(1)?;
            let instruction = &decoded[index];
            if instruction.start_pc == entry_pc || (index == range.start && block.back_target) {
                push_park(&mut parks, instruction, ParkKind::Before, widths, budget)?;
            }
            if matches!(
                instruction.opcode,
                Opcode::Await | Opcode::CallDirect | Opcode::CallClosure | Opcode::CallInterface
            ) {
                push_park(
                    &mut parks,
                    instruction,
                    ParkKind::Continuation,
                    widths,
                    budget,
                )?;
            }
        }
        block.parks = start..parks.len();
    }
    Ok(parks)
}

fn push_park(
    parks: &mut Vec<ParkLiveness>,
    instruction: &DecodedInstruction,
    kind: ParkKind,
    [width, watch_width]: [usize; 2],
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    let words = width + watch_width;
    budget.park_bytes(size_of::<ParkLiveness>() + words * size_of::<u64>())?;
    budget.work(words)?;
    parks.push(ParkLiveness {
        pc: instruction.start_pc as u32,
        kind,
        refs: vec![0; width].into_boxed_slice(),
        watched: vec![0; watch_width].into_boxed_slice(),
    });
    Ok(())
}

fn visit_block(
    steps: &[Step],
    decoded: &[DecodedInstruction],
    parks: &mut [ParkLiveness],
    live: &mut [u64],
    ref_count: usize,
    watches: &Watches,
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    let mut parks = parks.iter_mut().rev().peekable();
    let (refs, watched_refs) = live.split_at_mut(ref_count.div_ceil(64));
    let full_words = ref_count / 64;
    let tail_mask = (1u64 << (ref_count % 64)) - 1;
    for (step, instruction) in steps.iter().zip(decoded).rev() {
        let pc = instruction.start_pc as u32;
        let watched = watches.words(step.watch);
        budget.work(1 + watched.len())?;
        let effect = &step.effect;
        for slot in [effect.write, effect.temporary_write]
            .into_iter()
            .flatten()
            .filter(|&slot| (slot as usize) < ref_count)
        {
            set(refs, slot, false);
            if !watched_refs.is_empty() {
                set(watched_refs, slot, false);
            }
        }
        // A future watch of a written slot needs the new value, but an active
        // pre-instruction watch observes the old value even at a continuation.
        for &(word, bits) in watched {
            let Some(live_word) = watched_refs.get_mut(word) else {
                break;
            };
            *live_word |= if word < full_words {
                bits
            } else {
                bits & tail_mask
            };
        }
        if let Some(park) =
            parks.next_if(|park| park.pc == pc && park.kind == ParkKind::Continuation)
        {
            save(park, refs, watched_refs, budget)?;
        }
        // Include instruction inputs only when it will still execute. An
        // admitted callee or pending awaitable owns inputs to an in-flight op.
        for slot in effect
            .reads
            .into_iter()
            .flatten()
            .filter(|&slot| (slot as usize) < ref_count)
        {
            set(refs, slot, true);
        }
        if let Some(park) = parks.next_if(|park| park.pc == pc && park.kind == ParkKind::Before) {
            save(park, refs, watched_refs, budget)?;
        }
    }
    debug_assert!(parks.next().is_none());
    Ok(())
}

fn save(
    park: &mut ParkLiveness,
    refs: &[u64],
    watched: &[u64],
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    budget.work(refs.len() + watched.len())?;
    park.refs.copy_from_slice(refs);
    for ((out, &watch), &live) in park.watched.iter_mut().zip(watched).zip(refs) {
        *out = watch & !live;
    }
    Ok(())
}

fn union(destination: &mut [u64], source: &[u64]) -> bool {
    let mut changed = false;
    for (stored, incoming) in destination.iter_mut().zip(source) {
        let joined = *stored | incoming;
        changed |= joined != *stored;
        *stored = joined;
    }
    changed
}

fn set(bits: &mut [u64], slot: u32, present: bool) {
    let word = &mut bits[slot as usize / 64];
    let bit = 1 << (slot % 64);
    if present {
        *word |= bit;
    } else {
        *word &= !bit;
    }
}
