use super::{
    Budget, ParkLiveness, VerifyError, allocate,
    demand::{Effects, Predecessors, Solver, Transfer},
    flow::{Cfg, Step, Window},
    origins::Watches,
};
use std::{ops::Range, sync::Arc};

#[derive(Debug)]
struct Run {
    first: u32,
    end: u32,
    bits: u64,
}

#[derive(Debug)]
pub(super) struct Maps(Vec<(usize, Vec<Run>)>);

impl Maps {
    pub(super) fn word(&self, word: usize, ordinal: u32) -> u64 {
        let Ok(index) = self.0.binary_search_by_key(&word, |row| row.0) else {
            return 0;
        };
        let runs = &self.0[index].1;
        let i = runs.partition_point(|run| run.end <= ordinal);
        runs.get(i)
            .filter(|run| run.first <= ordinal)
            .map_or(0, |run| run.bits)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Demand<'a> {
    Program,
    Debug(&'a Watches),
}

impl Effects {
    fn index(
        steps: &[Step],
        flow: &Cfg,
        refs: usize,
        demand: Demand<'_>,
        budget: &mut Budget<'_>,
    ) -> Result<Self, VerifyError> {
        let mut result = Self::new(refs)?;
        for (id, range) in flow.reachable() {
            let mut changes = match demand {
                Demand::Program => None,
                Demand::Debug(watches) => Some(watches.after(steps[range.start].pc, budget)?),
            };
            for ordinal in range.clone() {
                budget.check()?;
                let step = &steps[ordinal];
                let effect = &step.effect;
                for slot in [effect.write, effect.temporary_write]
                    .into_iter()
                    .flatten()
                    .filter(|&slot| (slot as usize) < refs)
                {
                    let word = slot as usize / 64;
                    let kill = 1 << (slot % 64);
                    let read = match demand {
                        Demand::Program => 0,
                        Demand::Debug(watches) => watches.at(step.pc, word, budget)? & kill,
                    };
                    result.add(id, ordinal, word, read, kill)?;
                }
                match demand {
                    Demand::Program => {
                        for slot in effect
                            .reads
                            .into_iter()
                            .flatten()
                            .filter(|&slot| (slot as usize) < refs)
                        {
                            result.add(id, ordinal, slot as usize / 64, 1 << (slot % 64), 0)?;
                        }
                        if let Window::LocalRefs(locals) = &effect.window {
                            result.read_range(
                                id,
                                ordinal,
                                locals.start as usize..locals.end as usize,
                                budget,
                            )?;
                        }
                    }
                    Demand::Debug(watches) => {
                        // Between writes, demand at the final visible step
                        // flows back to all earlier steps in the block.
                        if ordinal + 1 == range.end {
                            for (word, bits) in watches.active(step.pc, budget)? {
                                result.add(id, ordinal, word, bits, 0)?;
                            }
                        } else {
                            for (word, before, after) in
                                changes.as_mut().unwrap().through(steps[ordinal + 1].pc)
                            {
                                budget.work(1)?;
                                result.add(id, ordinal, word, before & !after, 0)?;
                            }
                        }
                    }
                }
            }
        }
        Ok(result)
    }
}

pub(super) struct Analysis<'a> {
    steps: &'a [Step],
    flow: &'a Cfg,
    ref_count: usize,
    sites: Vec<Range<usize>>,
    predecessors: Predecessors,
}

impl<'a> Analysis<'a> {
    pub(super) fn new(
        steps: &'a [Step],
        flow: &'a Cfg,
        ref_count: usize,
        parks: &[ParkLiveness],
        budget: &mut Budget<'_>,
    ) -> Result<Self, VerifyError> {
        let mut sites = allocate(flow.block_count(), "suspension ranges")?;
        sites.resize(flow.block_count(), 0..0);
        let mut predecessors = Predecessors::new(flow.block_count())?;
        let mut site = 0;
        for (id, range, reachable) in flow.blocks() {
            budget.check()?;
            let start = site;
            while parks
                .get(site)
                .is_some_and(|p| (p.ordinal as usize) < range.end)
            {
                budget.check()?;
                site += 1;
            }
            if !reachable {
                continue;
            }
            sites[id] = start..site;
            for successor in steps[range.end - 1].control.destinations(range.end) {
                predecessors.edge(id, flow.block_index(successor), budget)?;
            }
        }
        Ok(Self {
            steps,
            flow,
            ref_count,
            sites,
            predecessors,
        })
    }

    pub(super) fn solve(
        &self,
        parks: &mut [ParkLiveness],
        demand: Demand<'_>,
        budget: &mut Budget<'_>,
    ) -> Result<(), VerifyError> {
        let effects = Effects::index(self.steps, self.flow, self.ref_count, demand, budget)?;
        let debug = matches!(demand, Demand::Debug(_));
        let mut solver = Solver::new(&self.predecessors)?;
        let mut maps = Vec::new();
        for (word, events) in effects.words.into_iter().enumerate() {
            if !events.iter().any(|e| e.reads != 0) {
                continue;
            }
            let runs = self.record(&mut solver, parks, &events, debug, budget)?;
            if !runs.is_empty() {
                maps.try_reserve(1)
                    .map_err(|_| VerifyError::Limit("suspension maps"))?;
                maps.push((word, runs));
            }
        }
        // Publish only a complete analysis. In particular an exhausted
        // optional budget cannot leave half a debugger map on the body.
        if !maps.is_empty() {
            let maps = Arc::new(Maps(maps));
            for park in parks {
                budget.check()?;
                if debug {
                    park.watched = Some(Arc::clone(&maps));
                } else {
                    park.program = Some(Arc::clone(&maps));
                }
            }
        }
        Ok(())
    }

    fn record(
        &self,
        solver: &mut Solver<'_>,
        parks: &[ParkLiveness],
        events: &[Transfer],
        debug: bool,
        budget: &mut Budget<'_>,
    ) -> Result<Vec<Run>, VerifyError> {
        let mut runs = Vec::new();
        let active = solver.solve(events, |id| !self.sites[id].is_empty(), budget)?;
        for (id, mut live, changes) in active {
            budget.check()?;
            let mut sites = self.sites[id].clone();
            for e in events[changes].iter().rev() {
                budget.check()?;
                if sites.is_empty() {
                    break;
                }
                if parks[sites.end - 1].ordinal > e.ordinal {
                    budget.work(sites.len().ilog2() as usize + 1)?;
                    let later = sites.start
                        + parks[sites.clone()].partition_point(|park| park.ordinal <= e.ordinal);
                    emit(&mut runs, parks, later..sites.end, live, budget)?;
                    sites.end = later;
                }
                live &= !e.kills;
                if debug {
                    live |= e.reads;
                }
                if !sites.is_empty() && parks[sites.end - 1].ordinal == e.ordinal {
                    sites.end -= 1;
                    emit(&mut runs, parks, sites.end..sites.end + 1, live, budget)?;
                }
                live |= e.reads;
            }
            emit(&mut runs, parks, sites, live, budget)?;
        }
        runs.reverse();
        Ok(runs)
    }
}

fn emit(
    runs: &mut Vec<Run>,
    parks: &[ParkLiveness],
    sites: Range<usize>,
    bits: u64,
    budget: &mut Budget<'_>,
) -> Result<(), VerifyError> {
    if bits == 0 || sites.is_empty() {
        return Ok(());
    }
    let first = parks[sites.start].ordinal;
    let end = parks.get(sites.end).map_or(u32::MAX, |p| p.ordinal);
    if let Some(previous) = runs.last_mut()
        && previous.first == end
        && previous.bits == bits
    {
        previous.first = first;
    } else {
        budget.work(1)?;
        runs.try_reserve(1)
            .map_err(|_| VerifyError::Limit("suspension runs"))?;
        runs.push(Run { first, end, bits });
    }
    Ok(())
}
