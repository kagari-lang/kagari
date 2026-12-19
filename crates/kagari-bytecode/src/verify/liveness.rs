use super::{
    Budget, ParkLiveness, VerifyError, allocate, charge,
    flow::{Cfg, Step},
    origins::Watches,
};
use std::{collections::VecDeque, mem::size_of, ops::Range};

const MAX_LIVE_STATE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct Block {
    predecessors: Vec<usize>,
    live_out: Box<[u64]>,
    queued: bool,
    visited: bool,
    merged: bool,
}

pub(super) fn await_site(
    pc: u32,
    ordinal: u32,
    ref_count: usize,
    budget: &mut Budget<'_>,
) -> Result<ParkLiveness, VerifyError> {
    let width = ref_count.div_ceil(64);
    budget.park_bytes(size_of::<ParkLiveness>() + width * size_of::<u64>())?;
    budget.check()?;
    Ok(ParkLiveness {
        pc,
        ordinal,
        program: zero_mask(width)?,
        watched: Box::default(),
    })
}

#[derive(Clone, Copy)]
pub(super) enum Demand<'a> {
    Program,
    Debug(&'a Watches),
}

/// Short-lived CFG and scratch reused by independently solved program and debug demand.
pub(super) struct Analysis<'a> {
    steps: &'a [Step],
    flow: &'a Cfg,
    ref_count: usize,
    blocks: Vec<Block>,
    live: Box<[u64]>,
}

impl<'a> Analysis<'a> {
    pub(super) fn new(
        steps: &'a [Step],
        flow: &'a Cfg,
        ref_count: usize,
        budget: &mut Budget<'_>,
    ) -> Result<Self, VerifyError> {
        let mut blocks = allocate(flow.block_count(), "liveness blocks")?;
        blocks.resize_with(flow.block_count(), Block::default);
        let words = ref_count.div_ceil(64);
        let state_bytes = words * size_of::<u64>();
        let mut bytes_left = MAX_LIVE_STATE_BYTES - state_bytes;
        for (id, range) in flow.reachable() {
            budget.check()?;
            charge(
                &mut bytes_left,
                state_bytes,
                "park liveness state per function",
            )?;
            blocks[id].live_out = zero_mask(words)?;
            for successor in steps[range.end - 1].control.destinations(range.end)? {
                budget.check()?;
                blocks[flow.block_index(successor)].predecessors.push(id);
            }
        }
        Ok(Self {
            steps,
            flow,
            ref_count,
            blocks,
            live: zero_mask(words)?,
        })
    }

    pub(super) fn solve(
        &mut self,
        parks: &mut [ParkLiveness],
        demand: Demand<'_>,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        let words = self.live.len();
        let debug = matches!(demand, Demand::Debug(_));
        if debug {
            for park in &mut *parks {
                budget.park_bytes(words * size_of::<u64>())?;
                budget.check()?;
                park.watched = zero_mask(words)?;
            }
        }
        let mut pending = VecDeque::new();
        for (id, _) in self.flow.reachable() {
            budget.check()?;
            let block = &mut self.blocks[id];
            if debug {
                block.visited = false;
                block.merged = false;
                block.live_out.fill(0);
            }
            block.queued = true;
            pending.push_front(id);
        }
        while let Some(id) = pending.pop_front() {
            let block = &mut self.blocks[id];
            block.queued = false;
            let range = self.flow.range(id);
            if block.visited {
                budget.work(words + range.len())?;
            }
            block.visited = true;
            self.live.copy_from_slice(&block.live_out);
            visit_block(
                self.steps,
                range,
                &mut [],
                &mut self.live,
                self.ref_count,
                demand,
                budget,
            )?;
            if self.live.iter().all(|&word| word == 0) {
                continue;
            }
            for index in 0..self.blocks[id].predecessors.len() {
                let predecessor = self.blocks[id].predecessors[index];
                let block = &mut self.blocks[predecessor];
                // Each retained row receives one initial nonempty input.
                // Additional fan-out and cyclic merges can multiply that cost.
                let changed = if block.merged {
                    budget.work(words)?;
                    union(&mut block.live_out, &self.live)
                } else {
                    block.live_out.copy_from_slice(&self.live);
                    block.merged = true;
                    true
                };
                if changed && !block.queued {
                    block.queued = true;
                    pending.push_back(predecessor);
                }
            }
        }
        self.record(parks, demand, budget)
    }

    fn record(
        &mut self,
        mut parks: &mut [ParkLiveness],
        demand: Demand<'_>,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        // Sites and blocks are both in instruction order. Leave unreachable sites
        // zeroed, and replay only the blocks containing a suspension point.
        for (id, range, reachable) in self.flow.blocks() {
            if parks.is_empty() {
                break;
            }
            budget.check()?;
            let mut count = 0;
            while parks
                .get(count)
                .is_some_and(|park| (park.ordinal as usize) < range.end)
            {
                budget.check()?;
                count += 1;
            }
            let (sites, rest) = parks.split_at_mut(count);
            parks = rest;
            if !sites.is_empty() && reachable {
                self.live.copy_from_slice(&self.blocks[id].live_out);
                visit_block(
                    self.steps,
                    range,
                    sites,
                    &mut self.live,
                    self.ref_count,
                    demand,
                    budget,
                )?;
            }
        }
        debug_assert!(parks.is_empty());
        Ok(())
    }
}

fn zero_mask(words: usize) -> Result<Box<[u64]>, VerifyError> {
    let mut mask = allocate(words, "liveness mask")?;
    mask.resize(words, 0);
    Ok(mask.into_boxed_slice())
}

fn visit_block(
    steps: &[Step],
    range: Range<usize>,
    parks: &mut [ParkLiveness],
    live: &mut [u64],
    ref_count: usize,
    demand: Demand<'_>,
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    let mut parks = parks.iter_mut().rev().peekable();
    let full_words = ref_count / 64;
    let tail_mask = (1u64 << (ref_count % 64)) - 1;
    for ordinal in range.rev() {
        let step = &steps[ordinal];
        budget.check()?;
        let effect = &step.effect;
        for slot in [effect.write, effect.temporary_write]
            .into_iter()
            .flatten()
            .filter(|&slot| (slot as usize) < ref_count)
        {
            set(live, slot, false);
        }
        if let Demand::Debug(watches) = demand {
            // A future watch of a written slot needs the new value, but an
            // active pre-instruction watch observes the old value.
            let watched = watches.words(step.watch);
            budget.work(watched.len())?;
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
        }
        if let Some(park) = parks.next_if(|park| park.ordinal as usize == ordinal) {
            match demand {
                Demand::Program => park.program.copy_from_slice(live),
                Demand::Debug(_) => {
                    for ((mask, &watch), &program) in
                        park.watched.iter_mut().zip(&*live).zip(&park.program)
                    {
                        *mask = watch & !program;
                    }
                }
            }
        }
        // Earlier awaits need all inputs, including those of synchronous calls.
        // The current pending awaitable has its own root.
        if matches!(demand, Demand::Program) {
            for slot in effect
                .local_reads(budget)?
                .filter(|&slot| (slot as usize) < ref_count)
            {
                set(live, slot, true);
            }
        }
    }
    debug_assert!(parks.next().is_none());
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
