use super::{
    Budget, ParkLiveness, VerifyError, charge,
    flow::{Flow, Step, Window},
    origins::Watches,
};
use crate::compact::word::DecodedInstruction;
use std::{collections::VecDeque, mem::size_of, ops::Range};

const MAX_LIVE_STATE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct Block {
    predecessors: Vec<usize>,
    live_out: Box<[u64]>,
    parks: Range<usize>,
    queued: bool,
}

pub(super) fn derive(
    ref_count: usize,
    decoded: &[DecodedInstruction],
    steps: &[Step],
    flow: &Flow,
    watches: &Watches,
    budget: &mut Budget<'_>,
) -> Result<Box<[ParkLiveness]>, VerifyError> {
    if !steps
        .iter()
        .any(|step| matches!(step.effect.window, Window::Await))
    {
        return Ok(Box::default());
    }
    let width = ref_count.div_ceil(64);
    let mut parks = Vec::new();
    let mut blocks: Vec<Block> = (0..flow.block_count()).map(|_| Block::default()).collect();
    let mut can_park = false;
    for (block, range, reachable) in flow.blocks() {
        budget.work(range.len())?;
        let start = parks.len();
        for index in range {
            if matches!(steps[index].effect.window, Window::Await) {
                budget.park_bytes(size_of::<ParkLiveness>() + width * size_of::<u64>())?;
                budget.work(width)?;
                parks.push(ParkLiveness {
                    pc: decoded[index].start_pc as u32,
                    refs: vec![0; width].into_boxed_slice(),
                });
                can_park |= reachable;
            }
        }
        blocks[block].parks = start..parks.len();
    }
    if !can_park {
        return Ok(parks.into_boxed_slice());
    }
    let mut pending = VecDeque::new();
    let mut bytes_left = MAX_LIVE_STATE_BYTES;
    for (id, range) in flow.reachable() {
        budget.work(1 + width)?;
        charge(
            &mut bytes_left,
            width * size_of::<u64>(),
            "park liveness state per function",
        )?;
        blocks[id].live_out = vec![0; width].into_boxed_slice();
        blocks[id].queued = true;
        pending.push_front(id);
        for successor in steps[range.end - 1].control.successors(range.end) {
            budget.work(1)?;
            blocks[flow.block_index(successor)].predecessors.push(id);
        }
    }
    let mut live = vec![0; width];
    while let Some(id) = pending.pop_front() {
        let block = &mut blocks[id];
        block.queued = false;
        budget.work(width)?;
        live.copy_from_slice(&block.live_out);
        visit_block(
            &steps[flow.range(id)],
            None,
            &mut live,
            ref_count,
            watches,
            budget,
        )?;
        // Monotonically union each block's live-in into the outgoing set of its predecessors.
        for index in 0..blocks[id].predecessors.len() {
            let predecessor = blocks[id].predecessors[index];
            let block = &mut blocks[predecessor];
            budget.work(width)?;
            if union(&mut block.live_out, &live) && !block.queued {
                block.queued = true;
                pending.push_back(predecessor);
            }
        }
    }
    for (id, range) in flow.reachable() {
        let block = &blocks[id];
        if !block.parks.is_empty() {
            budget.work(width)?;
            live.copy_from_slice(&block.live_out);
            visit_block(
                &steps[range],
                Some(&mut parks[block.parks.clone()]),
                &mut live,
                ref_count,
                watches,
                budget,
            )?;
        }
    }
    Ok(parks.into_boxed_slice())
}

fn visit_block(
    steps: &[Step],
    parks: Option<&mut [ParkLiveness]>,
    live: &mut [u64],
    ref_count: usize,
    watches: &Watches,
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    let mut parks = parks.into_iter().flat_map(|parks| parks.iter_mut().rev());
    let full_words = ref_count / 64;
    let tail_mask = (1u64 << (ref_count % 64)) - 1;
    for step in steps.iter().rev() {
        let watched = watches.words(step.watch);
        budget.work(1 + watched.len())?;
        let effect = &step.effect;
        for slot in [effect.write, effect.temporary_write]
            .into_iter()
            .flatten()
            .filter(|&slot| (slot as usize) < ref_count)
        {
            set(live, slot, false);
        }
        // The write kills the old value needed only after the instruction.
        // An active watch instead observes the pre-instruction value.
        for &(word, bits) in watched {
            let Some(live_word) = live.get_mut(word) else {
                break;
            };
            *live_word |= if word < full_words {
                bits
            } else {
                bits & tail_mask
            };
        }
        if matches!(effect.window, Window::Await)
            && let Some(park) = parks.next()
        {
            budget.work(live.len())?;
            park.refs.copy_from_slice(live);
        }
        // The current Await reads the operand before parking. Earlier Awaits
        // need that read for liveness, but this site's park mask does not.
        for slot in effect
            .reads
            .into_iter()
            .flatten()
            .filter(|slot| (*slot as usize) < ref_count)
        {
            set(live, slot, true);
        }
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
