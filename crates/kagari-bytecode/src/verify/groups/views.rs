//! A managed input returned to managed storage must not make a round
//! trip through scalar banks. Share one managed view across those calls.
//! A declaration with only one demand still has exactly one body.

use super::{Components, EXTERNAL, Frame, VerifiedCompactProgram};
use crate::word::Operands;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::ids::FunctionRef;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Primary,
    Managed,
}

#[derive(Default)]
struct Demand {
    incoming: bool,
    primary: bool,
    managed: bool,
    alternate: Option<FunctionRef>,
}

impl Demand {
    fn request(&mut self, mode: Mode) -> bool {
        let seen = match mode {
            Mode::Primary => &mut self.primary,
            Mode::Managed => &mut self.managed,
        };
        let new = !*seen;
        *seen = true;
        new
    }
}

impl Frame {
    fn ports(&self, graph: &mut Components) -> [usize; 2] {
        [self.signature.params, self.signature.result].map(|node| graph.root(node))
    }

    // Turning off a signature also turns off its connected local values,
    // including argument snapshots and watches. Unrelated groups survive.
    fn keep_managed(
        &mut self,
        graph: &mut Components,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let ports = self.ports(graph);
        let mut clear = |node: &mut usize| {
            if ports.contains(&graph.root(*node)) {
                *node = EXTERNAL;
            }
        };
        self.signature.params = EXTERNAL;
        self.signature.result = EXTERNAL;
        for site in self.sites.values_mut() {
            cancel.check()?;
            clear(&mut site.arguments);
            clear(&mut site.value);
        }
        for watch in self.watches.values_mut() {
            cancel.check()?;
            clear(watch);
        }
        Ok(())
    }
}

pub(super) fn select(
    program: &mut VerifiedCompactProgram,
    frames: &mut BTreeMap<usize, Frame>,
    graph: &mut Components,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let mut candidates = HashMap::<usize, Demand>::new();
    for (&index, frame) in frames.iter() {
        cancel.check()?;
        let ports = frame.ports(graph);
        if !ports.contains(&EXTERNAL) || frame.signature.managed_entry && ports != [EXTERNAL; 2] {
            candidates.insert(index, Demand::default());
        }
    }
    if !candidates.is_empty() {
        discover(program, frames, graph, &mut candidates, cancel)?;
        assign(program, frames, graph, &mut candidates, cancel)?;
    }
    for (&index, frame) in frames {
        cancel.check()?;
        for (&i, site) in &mut frame.sites {
            cancel.check()?;
            if site.target == [EXTERNAL; 2]
                || graph.root(site.arguments) != EXTERNAL
                || graph.root(site.value) != EXTERNAL
            {
                continue;
            }
            let Operands::CallDirect { target, .. } = program.decoded[index][i].operands else {
                continue;
            };
            // Remember the caller's preference even with a single body.
            // A later publication can introduce or retire the second view.
            let id = FunctionRef::new(target as usize);
            site.managed = Some(id);
            if let Some(demand) = candidates.get(&id.index()) {
                debug_assert!(demand.managed);
                site.target = [EXTERNAL; 2];
                site.managed = Some(demand.alternate.unwrap_or(id));
            }
        }
    }
    Ok(())
}

fn discover(
    program: &VerifiedCompactProgram,
    frames: &BTreeMap<usize, Frame>,
    graph: &mut Components,
    candidates: &mut HashMap<usize, Demand>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    // Start at entry points and zero-incoming private bodies before
    // crossing any forwarding chain. An arbitrary declaration order
    // must not create primary demand in a managed-only descendant.
    let mut pending = Vec::new();
    for (&index, frame) in frames {
        cancel.check()?;
        if let Some(demand) = candidates.get_mut(&index) {
            // A managed entry can itself call other grouped methods.
            // Propagate that demand before picking either physical body.
            if frame.signature.managed_entry && demand.request(Mode::Managed) {
                pending.push((index, Mode::Managed));
            }
        } else {
            pending.push((index, Mode::Primary));
        }
        for &i in frame.sites.keys() {
            cancel.check()?;
            if let Operands::CallDirect { target, .. } = program.decoded[index][i].operands
                && let Some(demand) = candidates.get_mut(&(target as usize))
            {
                demand.incoming = true;
            }
        }
    }
    // Disconnected cycles may still be addressed by retained bodies.
    // Give all remaining declarations their primary form simultaneously.
    for disconnected in [false, true] {
        for (&index, demand) in candidates.iter_mut() {
            cancel.check()?;
            if (!demand.incoming || disconnected) && !demand.primary && !demand.managed {
                demand.request(Mode::Primary);
                pending.push((index, Mode::Primary));
            }
        }
        while let Some((index, mode)) = pending.pop() {
            cancel.check()?;
            let frame = &frames[&index];
            let ports = frame.ports(graph);
            for (&i, site) in &frame.sites {
                cancel.check()?;
                let Operands::CallDirect { target, .. } = program.decoded[index][i].operands else {
                    continue;
                };
                let target = target as usize;
                let Some(demand) = candidates.get_mut(&target) else {
                    continue;
                };
                let managed = [site.arguments, site.value].into_iter().all(|node| {
                    let root = graph.root(node);
                    root == EXTERNAL || mode == Mode::Managed && ports.contains(&root)
                });
                let next = if managed {
                    Mode::Managed
                } else {
                    Mode::Primary
                };
                if demand.request(next) {
                    pending.push((target, next));
                }
            }
        }
    }
    Ok(())
}

fn assign(
    program: &mut VerifiedCompactProgram,
    frames: &mut BTreeMap<usize, Frame>,
    graph: &mut Components,
    candidates: &mut HashMap<usize, Demand>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let count = program.body_count();
    for index in 0..count {
        cancel.check()?;
        let Some(demand) = candidates.get_mut(&index) else {
            continue;
        };
        if demand.managed && demand.primary {
            let mut managed = frames[&index].clone();
            managed.keep_managed(graph, cancel)?;
            let view = append(program, index, cancel)?;
            frames.insert(view.index(), managed);
            demand.alternate = Some(view);
        } else if demand.managed {
            frames
                .get_mut(&index)
                .unwrap()
                .keep_managed(graph, cancel)?;
        }
    }
    Ok(())
}

// The verified product still owns just one declaration and one word
// stream. Only execution tables get another ordinal. Source-indexed facts
// are sorted, so copy each relevant run without rescanning other bodies.
fn append(
    program: &mut VerifiedCompactProgram,
    source: usize,
    cancel: &CancellationToken,
) -> Result<FunctionRef, Cancelled> {
    let view = FunctionRef::new(program.body_count());
    let id = FunctionRef::new(source);
    program.managed_views.push(id);
    program.decoded.push(program.decoded[source].clone());
    program.flow.push(program.flow[source].clone());
    program.owners.push(program.owners[source]);
    program.closures.push(None);
    program.park_liveness.push(Box::new([]));
    program.self_tail_calls.push(Box::new([]));
    program.inline_targets.push(None);
    if let Some(plan) = program.iterations.get(&id) {
        program.iterations.insert(view, plan.clone());
    }
    let receivers = &mut program.known_receivers;
    let start = receivers.partition_point(|s| s.function.index() < source);
    for i in start..receivers.len() {
        cancel.check()?;
        let mut entry = receivers[i];
        if entry.function != id {
            break;
        }
        entry.function = view;
        receivers.push(entry);
    }
    let reads = &mut program.field_reuses;
    let start = reads.partition_point(|s| s.function.index() < source);
    for i in start..reads.len() {
        cancel.check()?;
        let mut entry = reads[i];
        if entry.function != id {
            break;
        }
        entry.function = view;
        reads.push(entry);
    }
    let facts = &mut program.reference_facts;
    let start = facts.partition_point(|s| (s.0 as usize) < source);
    for i in start..facts.len() {
        cancel.check()?;
        let (function, pc, fact) = facts[i];
        if function as usize != source {
            break;
        }
        facts.push((view.index() as u32, pc, fact));
    }
    Ok(view)
}
