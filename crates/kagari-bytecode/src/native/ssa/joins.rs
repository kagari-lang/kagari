//! Resolve a block's first read through its actual incoming edges.
//! Group reads by place so long chains need only one row per block.
//! Intern a parameter before descending, including on irreducible cycles.

use super::{Graph, Place, Value, check, rename::Rename};
use crate::{native::scalar::ProjectionError, verify::operands::Slot};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{Home, Join};

/// Thread unresolved reads by position while projecting. Each record
/// is the block and the previous read of this position. The verified
/// instruction and operand budgets keep these temporary references
/// disjoint from executable IDs. Reserve u32::MAX for an unfilled
/// entry while gathering adjacent root copies.
#[derive(Default)]
pub(super) struct Requests {
    heads: Vec<u32>,
    records: Vec<(u32, u32)>,
    pub(super) has_local: bool,
    pub(super) has_window: bool,
}

impl Requests {
    pub(super) fn read(&mut self, pos: usize, block: u32, locals: usize) -> u32 {
        if pos >= self.heads.len() {
            self.heads.resize(pos + 1, u32::MAX);
        }
        self.has_local |= pos < locals;
        self.has_window |= pos >= locals;
        let index = self.records.len() as u32;
        self.records.push((block, self.heads[pos]));
        self.heads[pos] = index;
        !(index + 1)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

#[derive(Default)]
pub(in crate::native) struct Joins {
    pub(super) homes: Vec<Home>,
    pub(super) pool: Vec<Join>,
    resolved: Vec<u32>,
}

impl Rename for Joins {
    fn read(&mut self, id: &mut u32) {
        if let Some(&value) = self.resolved.get((!*id).wrapping_sub(1) as usize) {
            *id = value;
        }
    }

    fn root(&mut self, id: &mut u32) {
        self.read(id);
    }

    fn write_root(&mut self, _: &mut u32) {}

    fn forwarded(&mut self, id: &mut u32) {
        self.read(id);
    }

    fn write(&mut self, _: &mut u32) {}
}

pub(super) fn resolve(
    graph: &mut Graph<'_>,
    writes: &[u32],
    pending: &Requests,
    scalars: usize,
    locals: usize,
    cancel: &CancellationToken,
) -> Result<Joins, ProjectionError> {
    if pending.is_empty() {
        return Ok(Joins::default());
    }
    // A window move may alias a local block input. Resolve all locals
    // first. No local definition depends on a staged position's ID.
    let mut walk = Walk {
        entries: vec![None; graph.blocks.len()],
        graph,
        writes,
        stack: Vec::new(),
        open: Vec::new(),
        merges: Vec::new(),
        inputs: Vec::new(),
        output: Joins {
            resolved: vec![0; pending.records.len()],
            ..Joins::default()
        },
    };
    for (pos, &head) in pending.heads.iter().enumerate() {
        check(cancel)?;
        let place = if pos < scalars {
            Place::Local(Slot::Scalar(pos as u16))
        } else if pos < locals {
            Place::Local(Slot::Root((pos - scalars) as u16))
        } else {
            Place::Window(Slot::Scalar((pos - locals) as u16))
        };
        let mut i = head;
        while let Some(&(block, next)) = pending.records.get(i as usize) {
            check(cancel)?;
            walk.output.resolved[i as usize] = walk.parameter(place, block, cancel)?;
            i = next;
        }
    }
    Ok(walk.output)
}

// Within a single walk, !block is the provisional definition at that
// block, separate from the pending-use indices used by projection.
// Only a loop can observe a provisional ID. Alias chains end at a
// concrete definition or a still-open header.
fn canonical(entries: &mut [Option<Entry>], mut id: u32) -> u32 {
    let start = id;
    while let Some(&Some(Entry { value: next, .. })) = entries.get(!id as usize) {
        if next == id {
            break;
        }
        id = next;
    }
    let mut cursor = start;
    while cursor != id {
        let next = &mut entries[!cursor as usize]
            .as_mut()
            .expect("visited block")
            .value;
        cursor = *next;
        *next = id;
    }
    id
}

#[derive(Clone, Copy)]
struct Entry {
    place: Place,
    value: u32,
    // Index on the component stack, or MAX once all inputs are known.
    rank: u32,
}

struct Frame {
    block: u32,
    low: u32,
    base: usize,
    merges: usize,
}

struct Walk<'a, 'body> {
    graph: &'a mut Graph<'body>,
    writes: &'a [u32],
    entries: Vec<Option<Entry>>,
    stack: Vec<Frame>,
    inputs: Vec<u32>,
    open: Vec<u32>,
    // Destination and provisional value. The position within a group
    // is the predecessor position already established by the graph.
    merges: Vec<(u32, u32)>,
    output: Joins,
}

impl Walk<'_, '_> {
    fn push(&mut self, place: Place, block: u32) {
        let rank = self.open.len() as u32;
        self.open.push(block);
        self.entries[block as usize] = Some(Entry {
            place,
            value: !block,
            rank,
        });
        self.stack.push(Frame {
            block,
            low: rank,
            base: self.inputs.len(),
            merges: self.merges.len(),
        });
    }

    // Iterative Tarjan traversal over the dependencies for one place.
    // A write ends the search even when its block has an incoming cycle.
    fn parameter(
        &mut self,
        place: Place,
        start: u32,
        cancel: &CancellationToken,
    ) -> Result<u32, ProjectionError> {
        if self.entries[start as usize].is_some_and(|e| e.place == place) {
            return Ok(canonical(&mut self.entries, !start));
        }
        self.push(place, start);
        while let Some(frame) = self.stack.last_mut() {
            check(cancel)?;
            let block = frame.block as usize;
            let i = self.inputs.len() - frame.base;
            if let Some(&pred) = self.graph.predecessors(block).get(i) {
                let id = match self.graph.input(pred, block, place) {
                    Value::Ingress(Place::Local(Slot::Scalar(slot))) => slot.into(),
                    Value::Ingress(Place::Local(Slot::Root(slot))) => {
                        self.graph.flow.inputs[1] + u32::from(slot)
                    }
                    // StrConcatN defines its array immediately before
                    // the final string. Both share one original ordinal.
                    Value::Temporary(at) => self.writes[at] - 1,
                    Value::Write(at) => {
                        let mut id = self.writes[at];
                        self.output.read(&mut id);
                        id
                    }
                    Value::Selected(_, id) => id,
                    Value::Parameter(parent, _) => {
                        let Some(entry) = self.entries[parent].filter(|e| e.place == place) else {
                            self.inputs.push(!(parent as u32));
                            self.push(place, parent as u32);
                            continue;
                        };
                        frame.low = frame.low.min(entry.rank);
                        entry.value
                    }
                    _ => unreachable!("verified definition"),
                };
                self.inputs.push(id);
                continue;
            }
            let frame = self.stack.pop().expect("active block");
            self.join(&frame, cancel)?;
            self.inputs.truncate(frame.base);
            if frame.low == self.entries[block].unwrap().rank {
                self.close(place, &frame, cancel)?;
            } else if let Some(caller) = self.stack.last_mut() {
                caller.low = caller.low.min(frame.low);
            }
        }
        Ok(canonical(&mut self.entries, !start))
    }

    // Collapse single-input aliases as we go. Defer publication of
    // differing inputs until the whole cyclic component is closed.
    fn join(&mut self, frame: &Frame, cancel: &CancellationToken) -> Result<(), ProjectionError> {
        let mut first = None;
        for &value in &self.inputs[frame.base..] {
            check(cancel)?;
            let value = canonical(&mut self.entries, value);
            if value == !frame.block || first == Some(value) {
                continue;
            }
            if first.is_some() {
                for &value in &self.inputs[frame.base..] {
                    check(cancel)?;
                    self.merges.push((frame.block, value));
                }
                return Ok(());
            }
            first = Some(value);
        }
        self.entries[frame.block as usize].as_mut().unwrap().value =
            first.expect("reachable initialized parameter");
        Ok(())
    }

    // All inputs from outside this component now have final IDs. A
    // cycle with a single external definition transports that definition
    // unchanged, regardless of which block first demanded it.
    fn close(
        &mut self,
        place: Place,
        frame: &Frame,
        cancel: &CancellationToken,
    ) -> Result<(), ProjectionError> {
        for block in self.open.drain(frame.low as usize..) {
            check(cancel)?;
            self.entries[block as usize].as_mut().unwrap().rank = u32::MAX;
        }
        let edges = &mut self.merges[frame.merges..];
        if edges.is_empty() {
            return Ok(());
        }
        let mut unique = None;
        for &(_, source) in &*edges {
            check(cancel)?;
            let value = canonical(&mut self.entries, source);
            if (!value as usize) < self.entries.len() {
                continue;
            }
            if unique.is_some_and(|id| id != value) {
                unique = None;
                break;
            }
            unique = Some(value);
        }
        for group in edges.chunk_by(|a, b| a.0 == b.0) {
            check(cancel)?;
            let id = unique.unwrap_or_else(|| {
                let parameter = (self.graph.homes.len() + self.output.homes.len()) as u32;
                let home = match place {
                    Place::Local(Slot::Scalar(home)) => Home::Scalar(home),
                    Place::Local(Slot::Root(home)) => Home::Root(home),
                    // All window inputs have one verified type. Clean
                    // backedges exclude cyclic window definitions.
                    Place::Window(Slot::Scalar(_)) => {
                        let id = canonical(&mut self.entries, group[0].1) as usize;
                        self.graph
                            .homes
                            .get(id)
                            .copied()
                            .unwrap_or_else(|| self.output.homes[id - self.graph.homes.len()])
                    }
                    _ => unreachable!("scalar join"),
                };
                self.output.homes.push(home);
                parameter
            });
            self.entries[group[0].0 as usize].as_mut().unwrap().value = id;
        }
        if unique.is_none() {
            for group in edges.chunk_by_mut(|a, b| a.0 == b.0) {
                let block = group[0].0 as usize;
                for (_, value) in group.iter_mut() {
                    check(cancel)?;
                    *value = canonical(&mut self.entries, *value);
                }
                self.graph.blocks[block].parameters.push(
                    &mut self.output.pool,
                    self.graph.nodes[block].predecessors(&self.graph.incoming),
                    self.entries[block].unwrap().value,
                    group.iter().map(|&(_, value)| value),
                );
            }
        }
        self.merges.truncate(frame.merges);
        Ok(())
    }
}
