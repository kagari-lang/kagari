use super::{
    Budget, ParkLiveness, VerifyError, charge,
    flow::{Cfg, Step},
    origins::Watches,
};
use std::{collections::VecDeque, mem::size_of, ops::Range};

const MAX_LIVE_STATE_BYTES: usize = 32 * 1024 * 1024;

// Preserve the admission charge for a site and its two mask descriptors
// when sharing their allocation. Mask contents are charged separately.
const SITE_BYTES: usize = 5 * size_of::<usize>();
const _: () = assert!(size_of::<ParkLiveness>() <= SITE_BYTES);

#[derive(Default)]
struct Block {
    predecessors: Vec<usize>,
    // Program demand followed by Watch demand (the latter only if watches exist).
    live_out: Box<[u64]>,
    queued: bool,
}

pub(super) fn await_site(
    pc: u32,
    ordinal: u32,
    ref_count: usize,
    watches: &Watches,
    budget: &mut Budget<'_>,
) -> Result<ParkLiveness, VerifyError> {
    let width = ref_count.div_ceil(64);
    let watch_width = if watches.is_empty() { 0 } else { width };
    let words = width + watch_width;
    budget.park_bytes(SITE_BYTES + words * size_of::<u64>())?;
    budget.work(words)?;
    Ok(ParkLiveness {
        pc,
        ordinal,
        ref_words: width,
        masks: vec![0; words].into_boxed_slice(),
    })
}

pub(super) fn derive(
    mut parks: &mut [ParkLiveness],
    ref_count: usize,
    steps: &[Step],
    flow: &Cfg,
    watches: &Watches,
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    let Some(first) = parks.first() else {
        return Ok(());
    };
    let state_words = first.masks.len();
    let mut blocks: Vec<Block> = (0..flow.block_count()).map(|_| Block::default()).collect();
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
        visit_block(steps, range, &mut [], &mut live, ref_count, watches, budget)?;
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
    // Sites and blocks are both in instruction order. Leave unreachable sites
    // zeroed, and replay only the blocks containing a suspension point.
    for (id, range, reachable) in flow.blocks() {
        if parks.is_empty() {
            break;
        }
        budget.check()?;
        let mut count = 0;
        while parks
            .get(count)
            .is_some_and(|park| (park.ordinal as usize) < range.end)
        {
            budget.work(1)?;
            count += 1;
        }
        if count == 0 {
            continue;
        }
        let (sites, rest) = parks.split_at_mut(count);
        parks = rest;
        if reachable {
            budget.work(state_words)?;
            live.copy_from_slice(&blocks[id].live_out);
            visit_block(steps, range, sites, &mut live, ref_count, watches, budget)?;
        }
    }
    debug_assert!(parks.is_empty());
    Ok(())
}

fn visit_block(
    steps: &[Step],
    range: Range<usize>,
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
    for ordinal in range.rev() {
        let step = &steps[ordinal];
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
        if let Some(park) = parks.next_if(|park| park.ordinal as usize == ordinal) {
            save(park, refs, watched_refs, budget)?;
        }
        // Earlier awaits need all inputs, including those of synchronous calls.
        // The current pending awaitable has its own root.
        for slot in effect
            .local_reads(budget)?
            .filter(|&slot| (slot as usize) < ref_count)
        {
            set(refs, slot, true);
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
    let (program, debug) = park.masks.split_at_mut(park.ref_words);
    program.copy_from_slice(refs);
    for ((out, &watch), &live) in debug.iter_mut().zip(watched).zip(refs) {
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
