//! Resolve a block's first read through its actual incoming edges.
//! Group reads by place so long chains need only one row per block.
//! Intern a parameter before descending, including on irreducible cycles.

use super::{Bindings, Graph, Input, check};
use crate::native::scalar::ProjectionError;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{Home, JitBlock, Join, rename::Rename};

pub(super) struct Joins {
    pub(super) pool: Vec<Join>,
    resolved: Vec<u32>,
}

impl Rename for Joins {
    fn read(&mut self, id: &mut u32) {
        if let Some(&value) = self.resolved.get(!*id as usize) {
            *id = value;
        }
    }

    fn root(&mut self, id: &mut u32) {
        self.read(id);
    }

    fn write_root(&mut self, _: &mut u32) {}

    fn selected(&mut self, _: &mut u32) {}

    fn forwarded(&mut self, id: &mut u32) {
        self.read(id);
    }

    fn write(&mut self, _: &mut u32) {}
}

pub(super) fn resolve(
    blocks: &mut [JitBlock],
    homes: &mut Vec<Home>,
    bindings: &Bindings,
    cancel: &CancellationToken,
) -> Result<Joins, ProjectionError> {
    let mut walk = Walk {
        entries: vec![None; blocks.len()],
        graph: Graph::new(blocks, homes, bindings, cancel)?,
        stack: Vec::new(),
        open: Vec::new(),
        merges: Vec::new(),
        inputs: Vec::new(),
        output: Joins {
            resolved: vec![0; bindings.reads.len()],
            pool: Vec::new(),
        },
    };
    // A window move may alias a local block input. Visit local positions
    // first so their IDs are final when installing the window writes.
    for (pos, slot) in bindings.positions.iter().enumerate() {
        check(cancel)?;
        if slot.read == u32::MAX {
            continue;
        }
        let pos = pos as u32;
        for write in bindings.writes(slot) {
            check(cancel)?;
            let mut id = write.id;
            walk.output.read(&mut id);
            walk.graph.nodes[write.block as usize].write = Some((pos, id));
        }
        let mut i = slot.read;
        while let Some(&(block, next)) = bindings.reads.get(i as usize) {
            check(cancel)?;
            walk.output.resolved[i as usize] = walk.parameter(pos, block, cancel)?;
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
    place: u32,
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
    graph: Graph<'a>,
    entries: Vec<Option<Entry>>,
    stack: Vec<Frame>,
    inputs: Vec<u32>,
    open: Vec<u32>,
    // Destination and provisional value. The position within a group
    // is the predecessor position already established by the graph.
    merges: Vec<(u32, u32)>,
    output: Joins,
}

impl Walk<'_> {
    fn push(&mut self, place: u32, block: u32) {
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
        place: u32,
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
                    Input::Definition(id) => id,
                    Input::Parameter(parent) => {
                        let Some(entry) =
                            self.entries[parent as usize].filter(|e| e.place == place)
                        else {
                            self.inputs.push(!parent);
                            self.push(place, parent);
                            continue;
                        };
                        frame.low = frame.low.min(entry.rank);
                        entry.value
                    }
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
        place: u32,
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
                let parameter = self.graph.homes.len() as u32;
                let home = self.graph.bindings.home(place).unwrap_or_else(|| {
                    // All window inputs have one verified type. Clean
                    // backedges exclude cyclic window definitions.
                    let id = canonical(&mut self.entries, group[0].1) as usize;
                    match self.graph.homes[id] {
                        Home::Scalar(slot) => Home::Scalar(slot),
                        Home::Local(_) | Home::Value(_) => {
                            unreachable!("projection has no temporaries")
                        }
                        // A representative declaration supplies the type,
                        // not a location from which to reload this root.
                        Home::Root(slot) | Home::RootWindow(slot) => Home::RootWindow(slot),
                    }
                });
                self.graph.homes.push(home);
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
