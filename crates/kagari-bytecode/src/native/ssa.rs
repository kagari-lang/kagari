//! Resolve verified definitions on the actual projected control-flow graph.
//! Identities are scoped to this compilation unit. A declaration supplies
//! the exact Value or Cell type, independent of the reaching definition.

pub(super) mod definitions;
mod joins;

use super::{check, scalar::ProjectionError};
use crate::verify::{flow::VerifiedFlow, operands::Slot};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{BlockParams, Home, JitBlock, ScalarTerminator};
use std::{iter, ops::Range};

/// Positions are local scalars, local roots, staged scalars and staged
/// roots, in that order. A block has at most one input and exit per position.
struct Position {
    // Current definition, including an unresolved block input.
    block: u32,
    id: u32,
    // Separate list heads: reading an input never creates an exit write.
    read: u32,
    write: u32,
}

impl Position {
    fn new(block: u32, id: u32) -> Self {
        Self {
            block,
            id,
            read: u32::MAX,
            write: u32::MAX,
        }
    }
}

struct Write {
    block: u32,
    id: u32,
    previous: u32,
}

struct Bindings {
    scalars: usize,
    locals: usize,
    root_window: usize,
    scalar_inputs: u32,
    collect_exits: bool,
    positions: Vec<Position>,
    reads: Vec<(u32, u32)>,
    writes: Vec<Write>,
}

impl Bindings {
    fn new(flow: &VerifiedFlow, scalars: usize, roots: usize, outgoing_scalars: usize) -> Self {
        let [root_inputs, scalar_inputs] = flow.inputs;
        let mut positions = Vec::new();
        let backedge = flow.jumps_to_entry();
        if !backedge {
            positions.extend((0..scalar_inputs).map(|id| Position::new(0, id)));
            if root_inputs > 0 {
                positions.resize_with(scalars, || Position::new(u32::MAX, 0));
                positions.extend((0..root_inputs).map(|id| Position::new(0, scalar_inputs + id)));
            }
        }
        let locals = scalars + roots;
        Self {
            scalars,
            locals,
            root_window: locals + outgoing_scalars,
            scalar_inputs,
            collect_exits: flow.len() > 1 || backedge,
            positions,
            reads: Vec::new(),
            writes: Vec::new(),
        }
    }

    fn local(&self, slot: Slot) -> usize {
        match slot {
            Slot::Scalar(index) => usize::from(index),
            Slot::Root(index) => self.scalars + usize::from(index),
        }
    }

    fn window(&self, slot: Slot) -> usize {
        match slot {
            Slot::Scalar(offset) => self.locals + usize::from(offset),
            Slot::Root(offset) => self.root_window + usize::from(offset),
        }
    }

    fn home(&self, pos: u32) -> Option<Home> {
        let pos = pos as usize;
        if pos < self.scalars {
            Some(Home::Scalar(pos as u16))
        } else if pos < self.locals {
            Some(Home::Root((pos - self.scalars) as u16))
        } else {
            None
        }
    }

    fn ensure(&mut self, pos: usize) {
        if self.positions.len() <= pos {
            self.positions
                .resize_with(pos + 1, || Position::new(u32::MAX, 0));
        }
    }

    fn read(&mut self, block: u32, pos: usize) -> u32 {
        self.ensure(pos);
        let slot = &mut self.positions[pos];
        if slot.block != block {
            // The verified budgets keep temporary references disjoint from
            // executable IDs. Resolve them when sealing the graph.
            slot.block = block;
            let index = self.reads.len() as u32;
            self.reads.push((block, slot.read));
            slot.read = index;
            slot.id = !index;
        }
        slot.id
    }

    fn define(&mut self, block: u32, pos: usize, id: u32) {
        self.ensure(pos);
        let slot = &mut self.positions[pos];
        slot.block = block;
        slot.id = id;
        if !self.collect_exits {
            return;
        }
        if let Some(write) = self.writes.get_mut(slot.write as usize)
            && write.block == block
        {
            write.id = id;
        } else {
            let index = self.writes.len() as u32;
            self.writes.push(Write {
                block,
                id,
                previous: slot.write,
            });
            slot.write = index;
        }
    }

    fn writes(&self, slot: &Position) -> impl Iterator<Item = &Write> {
        iter::successors(self.writes.get(slot.write as usize), |write| {
            self.writes.get(write.previous as usize)
        })
    }
}

/// The exit skips single-predecessor chains with no demanded writes.
/// Reuse one (position, ID) row per block across successive searches.
#[derive(Clone, Default)]
struct Node {
    incoming: Range<u32>,
    exit: u32,
    write: Option<(u32, u32)>,
}

impl Node {
    fn predecessors<'a>(&self, incoming: &'a [u32]) -> &'a [u32] {
        &incoming[self.incoming.start as usize..self.incoming.end as usize]
    }
}

/// Count incoming edges in one pass, then fill each range backwards.
/// Switch keys may name the same target repeatedly. Visits from one
/// source are consecutive within each target, so store the source once.
/// Verification bounds both instruction and switch operand counts.
fn predecessors(
    blocks: &[JitBlock],
    nodes: &mut [Node],
    cancel: &CancellationToken,
) -> Result<Vec<u32>, ProjectionError> {
    nodes[0].incoming.end = 1;
    for block in blocks {
        for to in block.terminator.successors() {
            check(cancel)?;
            nodes[to].incoming.end += 1;
        }
    }
    let mut end = 0;
    for node in nodes.iter_mut() {
        check(cancel)?;
        end += node.incoming.end;
        node.incoming = end..end;
    }
    let mut incoming = vec![0; end as usize];
    // The implicit entry sorts after real block IDs.
    nodes[0].incoming.start -= 1;
    incoming[nodes[0].incoming.start as usize] = BlockParams::ENTRY;
    for (from, block) in blocks.iter().enumerate().rev() {
        for to in block.terminator.successors() {
            check(cancel)?;
            let range = &mut nodes[to].incoming;
            if range.start == range.end || incoming[range.start as usize] != from as u32 {
                range.start -= 1;
                incoming[range.start as usize] = from as u32;
            }
        }
    }
    Ok(incoming)
}

enum Input {
    Definition(u32),
    Parameter(u32),
}

struct Graph<'a> {
    blocks: &'a mut [JitBlock],
    homes: &'a mut Vec<Home>,
    bindings: &'a Bindings,
    nodes: Vec<Node>,
    incoming: Vec<u32>,
}

impl<'a> Graph<'a> {
    fn new(
        blocks: &'a mut [JitBlock],
        homes: &'a mut Vec<Home>,
        bindings: &'a Bindings,
        cancel: &CancellationToken,
    ) -> Result<Self, ProjectionError> {
        let mut nodes = vec![Node::default(); blocks.len()];
        let incoming = predecessors(blocks, &mut nodes, cancel)?;
        // A block writing any demanded position must keep its own exit.
        for slot in &bindings.positions {
            check(cancel)?;
            if slot.read != u32::MAX {
                for write in bindings.writes(slot) {
                    check(cancel)?;
                    nodes[write.block as usize].exit = write.block;
                }
            }
        }
        for block in 1..nodes.len() {
            check(cancel)?;
            // A selection can define a local on just one incoming edge.
            // Block zero always has an implicit ABI predecessor.
            nodes[block].exit = match nodes[block].predecessors(&incoming) {
                &[pred]
                    if nodes[block].exit != block as u32
                        && (pred as usize) < block
                        && !matches!(
                            blocks[pred as usize].terminator,
                            ScalarTerminator::Select(_)
                        ) =>
                {
                    nodes[pred as usize].exit
                }
                _ => block as u32,
            };
        }
        Ok(Self {
            blocks,
            homes,
            bindings,
            nodes,
            incoming,
        })
    }

    fn predecessors(&self, block: usize) -> &[u32] {
        self.nodes[block].predecessors(&self.incoming)
    }

    fn input(&self, pred: u32, block: usize, pos: u32) -> Input {
        if pred == BlockParams::ENTRY {
            let id = match self.bindings.home(pos) {
                Some(Home::Scalar(slot)) => u32::from(slot),
                Some(Home::Root(slot)) => self.bindings.scalar_inputs + u32::from(slot),
                Some(Home::RootWindow(_) | Home::Value(_) | Home::Local(_)) | None => {
                    unreachable!("verified clean entry")
                }
            };
            return Input::Definition(id);
        }
        if let ScalarTerminator::Select(table) = &self.blocks[pred as usize].terminator
            && table.target == block
            && let Some(Home::Scalar(local)) = self.bindings.home(pos)
            && let Some(&id) = table
                .dst
                .iter()
                .find(|&&id| self.homes[id as usize] == Home::Scalar(local))
        {
            return Input::Definition(id);
        }
        let owner = self.nodes[pred as usize].exit;
        match self.nodes[owner as usize].write {
            Some((place, id)) if place == pos => Input::Definition(id),
            _ => Input::Parameter(owner),
        }
    }
}
