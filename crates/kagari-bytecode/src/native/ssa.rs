//! Resolve verified definitions on the actual projected control-flow graph.
//! Identities are scoped to this compilation unit. A declaration supplies
//! the exact Value or Cell type, independent of the reaching definition.

pub(super) mod definitions;
pub(super) mod extent;
mod joins;
mod rename;

use super::{check, scalar::ProjectionError};
use crate::verify::{
    flow::VerifiedFlow,
    operands::{Outgoing, Slot},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{BlockParams, Home, JitBlock, ScalarTerminator};
use std::ops::Range;

/// Window positions are independent of locals. A move binds the
/// evaluated definition even if its source is later overwritten.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Place {
    Local(Slot),
    Window(Slot),
}

/// An operation identity is its original decoded ordinal. A parameter
/// belongs to a block entrance, including one with a backedge to entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Value {
    Ingress(Place),
    Write(usize),
    Temporary(usize),
    Parameter(usize, Place),
    /// The lookup result exists only on a successful selection edge.
    Selected(usize, u32),
}

/// Original definitions and a slice of the shared predecessor
/// table. The exit identifies the last nontrivial block on a chain.
#[derive(Clone, Default)]
struct Node {
    writes: Range<u32>,
    incoming: Range<u32>,
    exit: u32,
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

/// Include definitions only in namespaces with unresolved uses.
/// A call whose inputs were all bound locally needs no window index.
pub(super) struct Demand {
    pub(super) locals: bool,
    pub(super) window: bool,
}

/// Resolve a read by position within its block. Keep only actual writes
/// in the index. A pass-through block has no slot table to copy.
pub(super) struct Graph<'a> {
    flow: &'a VerifiedFlow,
    blocks: &'a mut [JitBlock],
    starts: &'a [Option<usize>],
    homes: &'a [Home],
    nodes: Vec<Node>,
    incoming: Vec<u32>,
    writes: Vec<(Place, u32)>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(
        flow: &'a VerifiedFlow,
        blocks: &'a mut [JitBlock],
        starts: &'a [Option<usize>],
        demand: Demand,
        homes: &'a [Home],
        cancel: &CancellationToken,
    ) -> Result<Self, ProjectionError> {
        let mut nodes = vec![Node::default(); blocks.len()];
        let incoming = predecessors(blocks, &mut nodes, cancel)?;
        // Synthetic control blocks have no decoded operations. Eliminated
        // rows contribute only the definition on the selection's hit edge.
        let mut writes = Vec::new();
        for (source, &index) in starts.iter().enumerate() {
            check(cancel)?;
            let Some(block) = index else { continue };
            let start = writes.len();
            for at in flow.operations(source) {
                check(cancel)?;
                let op = &flow.operands.operations[at];
                if demand.locals {
                    for slot in [op.temporary, op.write].into_iter().flatten() {
                        writes.push((Place::Local(slot), at as u32));
                    }
                }
                if demand.window
                    && let Outgoing::Move(slot) = op.outgoing
                {
                    writes.push((Place::Window(slot), at as u32));
                }
            }
            // Each lookup knows its block. Keep only that block's
            // definitions in the search, including on a loop backedge.
            writes[start..].sort_unstable();
            nodes[block].writes = start as u32..writes.len() as u32;
        }
        for block in 0..nodes.len() {
            check(cancel)?;
            // An incoming selection may define a local on just one edge.
            // Entry has an implicit ABI predecessor even with a backedge.
            nodes[block].exit = match nodes[block].predecessors(&incoming) {
                &[pred]
                    if nodes[block].writes.start == nodes[block].writes.end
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
            flow,
            blocks,
            starts,
            homes,
            nodes,
            incoming,
            writes,
        })
    }

    fn predecessors(&self, block: usize) -> &[u32] {
        self.nodes[block].predecessors(&self.incoming)
    }

    fn block(&self, ordinal: usize) -> usize {
        self.starts[self.flow.containing(ordinal)].expect("projected instruction")
    }

    fn read(&self, ordinal: usize, operand: usize) -> Value {
        let block = self.block(ordinal);
        let slot =
            self.flow.operands.operations[ordinal].reads[operand].expect("verified local input");
        self.before(block, ordinal, Place::Local(slot))
    }

    fn before(&self, block: usize, end: usize, slot: Place) -> Value {
        let range = &self.nodes[block].writes;
        let writes = &self.writes[range.start as usize..range.end as usize];
        let at = writes.partition_point(|&item| item < (slot, end as u32));
        if let Some(&(place, ordinal)) = writes[..at].last()
            && place == slot
        {
            let ordinal = ordinal as usize;
            let op = &self.flow.operands.operations[ordinal];
            if let Place::Local(local) = slot
                && op.write != Some(local)
            {
                return Value::Temporary(ordinal);
            }
            return Value::Write(ordinal);
        }
        Value::Parameter(block, slot)
    }

    fn exit(&self, predecessor: usize, slot: Place) -> Value {
        let owner = self.nodes[predecessor].exit as usize;
        self.before(owner, u32::MAX as usize, slot)
    }

    /// ABI ingress is an extra predecessor of block zero. Polling a
    /// taken backedge does not reload captures or parameters.
    fn inputs(&self, block: usize, slot: Place) -> impl Iterator<Item = Value> + '_ {
        self.predecessors(block)
            .iter()
            .map(move |&pred| self.input(pred, block, slot))
    }

    fn input(&self, pred: u32, block: usize, slot: Place) -> Value {
        if pred == BlockParams::ENTRY {
            return Value::Ingress(slot);
        }
        let pred = pred as usize;
        if let Place::Local(Slot::Scalar(local)) = slot
            && let ScalarTerminator::Select(table) = &self.blocks[pred].terminator
            && table.target == block
            && let Some(&id) = table
                .dst
                .iter()
                .find(|&&id| self.homes[id as usize] == Home::Scalar(local))
        {
            return Value::Selected(pred, id);
        }
        self.exit(pred, slot)
    }
}
