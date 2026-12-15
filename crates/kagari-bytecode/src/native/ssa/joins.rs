//! Resolve a block's first read through its actual incoming edges.
//! Group reads by place so long chains need only one row per block.
//! Intern a parameter before descending, including on irreducible cycles.

use super::{Graph, Place, Value, check, rename::Rename};
use crate::{native::scalar::ProjectionError, verify::operands::Slot};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::EdgeArgument;

/// Thread unresolved reads by position while projecting. Each record
/// is the block and the previous read of this position. The verified
/// instruction and operand budgets keep these temporary references
/// (numbered down from u32::MAX) disjoint from executable IDs.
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
        !index
    }

    pub(super) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

#[derive(Default)]
pub(in crate::native) struct Joins {
    pub(super) homes: Vec<u16>,
    pub(super) transfers: Vec<EdgeArgument>,
    resolved: Vec<u32>,
}

impl Rename for Joins {
    fn read(&mut self, id: &mut u32) {
        if let Some(&value) = self.resolved.get(!*id as usize) {
            *id = value;
        }
    }

    fn forwarded(&mut self, id: &mut u32) {
        self.read(id);
    }

    fn write(&mut self, _: &mut u32) {}
}

pub(super) fn resolve(
    graph: &Graph<'_>,
    writes: &[u32],
    pending: &Requests,
    locals: usize,
    cancel: &CancellationToken,
) -> Result<Joins, ProjectionError> {
    if pending.is_empty() {
        return Ok(Joins::default());
    }
    // A window move may alias a local block input. Resolve all locals
    // first. No local definition depends on a staged position's ID.
    let mut walk = Walk {
        graph,
        writes,
        entries: vec![None; graph.blocks.len()],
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
        let place = if pos < locals {
            Place::Local(Slot::Scalar(pos as u16))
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
    walk.output.transfers.sort_unstable();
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

struct Walk<'a> {
    graph: &'a Graph<'a>,
    writes: &'a [u32],
    entries: Vec<Option<Entry>>,
    stack: Vec<Frame>,
    inputs: Vec<(u32, u32)>,
    open: Vec<u32>,
    merges: Vec<EdgeArgument>,
    output: Joins,
}

impl Walk<'_> {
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
        if block == 0 {
            let Place::Local(Slot::Scalar(slot)) = place else {
                unreachable!("initialized scalar entry")
            };
            self.inputs.push((EdgeArgument::ENTRY, slot.into()));
        }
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
            let i = self.inputs.len() - frame.base - usize::from(block == 0);
            if let Some(&pred) = self.graph.predecessors(block).get(i) {
                let id = match self.graph.input(pred as usize, block, place) {
                    Value::Write(at) => {
                        let mut id = self.writes[at];
                        self.output.read(&mut id);
                        id
                    }
                    Value::Selected(_, id) => id,
                    Value::Parameter(parent, _) => {
                        let Some(entry) = self.entries[parent].filter(|e| e.place == place) else {
                            self.inputs.push((pred, !(parent as u32)));
                            self.push(place, parent as u32);
                            continue;
                        };
                        frame.low = frame.low.min(entry.rank);
                        entry.value
                    }
                    _ => unreachable!("verified scalar definition"),
                };
                self.inputs.push((pred, id));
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
        for &(_, value) in &self.inputs[frame.base..] {
            check(cancel)?;
            let value = canonical(&mut self.entries, value);
            if value == !frame.block || first == Some(value) {
                continue;
            }
            if first.is_some() {
                for &(from, value) in &self.inputs[frame.base..] {
                    check(cancel)?;
                    self.merges.push(EdgeArgument {
                        from,
                        to: frame.block,
                        parameter: !frame.block,
                        value,
                    });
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
        for edge in &*edges {
            check(cancel)?;
            let value = canonical(&mut self.entries, edge.value);
            if (!value as usize) < self.entries.len() {
                continue;
            }
            if unique.is_some_and(|id| id != value) {
                unique = None;
                break;
            }
            unique = Some(value);
        }
        for group in edges.chunk_by(|a, b| a.to == b.to) {
            check(cancel)?;
            let id = unique.unwrap_or_else(|| {
                let parameter = (self.graph.homes.len() + self.output.homes.len()) as u32;
                let home = match place {
                    Place::Local(Slot::Scalar(home)) => home,
                    // All window inputs have one verified type. Clean
                    // backedges exclude cyclic window definitions.
                    Place::Window(Slot::Scalar(_)) => {
                        let id = canonical(&mut self.entries, group[0].value) as usize;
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
            self.entries[group[0].to as usize].as_mut().unwrap().value = id;
        }
        if unique.is_none() {
            for edge in &*edges {
                check(cancel)?;
                self.output.transfers.push(EdgeArgument {
                    parameter: canonical(&mut self.entries, edge.parameter),
                    value: canonical(&mut self.entries, edge.value),
                    ..*edge
                });
            }
        }
        self.merges.truncate(frame.merges);
        Ok(())
    }
}
