//! Word-wise backward demand shared by suspension admission and local
//! root preparation. Each consumer indexes and records its own points.

use super::{Budget, VerifyError, allocate};
use std::{collections::VecDeque, mem, ops::Range};

/// One word of a nontrivial transfer. Reads apply before the instruction.
/// A pending Await saves the post-kill value before adding its own inputs.
pub(super) struct Transfer {
    // A reachable block and its ordinal fit the verified word count.
    block: u32,
    pub(super) ordinal: u32,
    pub(super) reads: u64,
    pub(super) kills: u64,
}

pub(super) struct Effects {
    pub(super) words: Vec<Vec<Transfer>>,
    refs: usize,
}

impl Effects {
    pub(super) fn new(refs: usize) -> Result<Self, VerifyError> {
        let count = refs.div_ceil(64);
        let mut words = allocate(count, "reference demand words")?;
        words.resize_with(count, Vec::new);
        Ok(Self { words, refs })
    }

    pub(super) fn read_range(
        &mut self,
        block: usize,
        ordinal: usize,
        range: Range<usize>,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        if range.is_empty() {
            return Ok(());
        }
        for word in range.start / 64..range.end.div_ceil(64) {
            budget.work(1)?;
            let lo = range.start.saturating_sub(word * 64);
            let hi = (range.end - word * 64).min(64);
            let bits = (u64::MAX << lo) & (u64::MAX >> (64 - hi));
            self.add(block, ordinal, word, bits, 0)?;
        }
        Ok(())
    }

    pub(super) fn add(
        &mut self,
        block: usize,
        ordinal: usize,
        word: usize,
        reads: u64,
        kills: u64,
    ) -> Result<(), VerifyError> {
        let Some(events) = self.words.get_mut(word) else {
            return Ok(());
        };
        let valid = u64::MAX >> (64 - (self.refs - word * 64).min(64));
        let reads = reads & valid;
        if reads | kills == 0 {
            return Ok(());
        }
        if let Some(last) = events.last_mut()
            && last.ordinal == ordinal as u32
        {
            last.reads |= reads;
            last.kills |= kills;
        } else {
            events
                .try_reserve(1)
                .map_err(|_| VerifyError::Limit("reference transfers"))?;
            events.push(Transfer {
                block: block as u32,
                ordinal: ordinal as u32,
                reads,
                kills,
            });
        }
        Ok(())
    }
}

pub(super) struct Predecessors(Vec<Vec<usize>>);

impl Predecessors {
    pub(super) fn new(count: usize) -> Result<Self, VerifyError> {
        let mut blocks = allocate(count, "reference demand blocks")?;
        blocks.resize_with(count, Vec::new);
        Ok(Self(blocks))
    }

    pub(super) fn edge(
        &mut self,
        from: usize,
        to: usize,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        budget.work(1)?;
        let incoming = &mut self.0[to];
        incoming
            .try_reserve(1)
            .map_err(|_| VerifyError::Limit("reference demand predecessors"))?;
        incoming.push(from);
        Ok(())
    }
}

#[derive(Default)]
struct Lane {
    live_out: u64,
    input: u64,
    kills: u64,
    events: Range<usize>,
    touched: bool,
    queued: bool,
}

/// Reuse one word of block state. Transfer summaries seed every reachable
/// use, including loops with no exit. Only changed inputs propagate to predecessors.
pub(super) struct Solver<'a> {
    blocks: &'a Predecessors,
    lanes: Vec<Lane>,
    touched: Vec<usize>,
    pending: VecDeque<usize>,
}

impl<'a> Solver<'a> {
    pub(super) fn new(blocks: &'a Predecessors) -> Result<Self, VerifyError> {
        let mut lanes = allocate(blocks.0.len(), "demand lanes")?;
        lanes.resize_with(blocks.0.len(), Lane::default);
        let mut pending = VecDeque::new();
        pending
            .try_reserve_exact(blocks.0.len())
            .map_err(|_| VerifyError::Limit("demand queue"))?;
        Ok(Self {
            blocks,
            lanes,
            pending,
            touched: allocate(blocks.0.len(), "active demand lanes")?,
        })
    }

    fn touch(&mut self, id: usize) {
        if !self.lanes[id].touched {
            self.lanes[id].touched = true;
            self.touched.push(id);
        }
    }

    pub(super) fn solve(
        &mut self,
        events: &[Transfer],
        keep: impl Fn(usize) -> bool,
        budget: &mut Budget<'_>,
    ) -> Result<impl Iterator<Item = (usize, u64, Range<usize>)> + '_, VerifyError> {
        let mut end = events.len();
        for group in events.chunk_by(|a, b| a.block == b.block).rev() {
            let id = group[0].block as usize;
            self.touch(id);
            let lane = &mut self.lanes[id];
            lane.events = end - group.len()..end;
            end -= group.len();
            for e in group.iter().rev() {
                budget.check()?;
                lane.input = (lane.input & !e.kills) | e.reads;
                lane.kills |= e.kills;
            }
            if lane.input != 0 {
                lane.queued = true;
                self.pending.push_back(id);
            }
        }
        while let Some(id) = self.pending.pop_front() {
            self.lanes[id].queued = false;
            let input = self.lanes[id].input;
            for &pred in &self.blocks.0[id] {
                budget.work(1)?;
                self.touch(pred);
                let lane = &mut self.lanes[pred];
                lane.live_out |= input;
                let added = input & !lane.kills & !lane.input;
                if added != 0 {
                    lane.input |= added;
                    if !lane.queued {
                        self.pending.push_back(pred);
                        lane.queued = true;
                    }
                }
            }
        }
        self.touched.retain(|&id| {
            if keep(id) {
                true
            } else {
                self.lanes[id] = Lane::default();
                false
            }
        });
        let count = self.touched.len();
        if count > 1 {
            // Order only touched blocks unless a linear scan costs less.
            let sorting = count.saturating_mul(count.ilog2() as usize + 1);
            budget.work(sorting.min(self.lanes.len()))?;
            if sorting < self.lanes.len() {
                self.touched.sort_unstable();
            } else {
                self.touched.clear();
                for (id, lane) in self.lanes.iter().enumerate() {
                    budget.check()?;
                    if lane.touched {
                        self.touched.push(id);
                    }
                }
            }
        }
        Ok(self.touched.drain(..).rev().map(|id| {
            let lane = mem::take(&mut self.lanes[id]);
            (id, lane.live_out, lane.events)
        }))
    }
}
