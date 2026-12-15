//! Resolve verified definitions on the actual projected control-flow graph.
//! Identities are scoped to this compilation unit. A declaration supplies
//! the exact Value or Cell type, independent of the reaching definition.

pub(super) mod arguments;
pub(super) mod extent;

use super::{check, scalar::ProjectionError};
use crate::verify::{
    flow::VerifiedFlow,
    operands::{Outgoing, Slot},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{JitBlock, ScalarTerminator};
use std::ops::Range;

/// Window coordinates are independent of locals. A move has its own
/// definition at the instant its input is evaluated.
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
    Selected(usize),
}

/// Original decoded operations and a slice of the shared predecessor
/// table. The exit identifies the last nontrivial block on a chain.
#[derive(Clone, Default)]
struct Node {
    ops: Range<u32>,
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
    blocks: &'a [JitBlock],
    starts: &'a [Option<usize>],
    nodes: Vec<Node>,
    incoming: Vec<u32>,
    writes: Vec<(Place, u32)>,
}

impl<'a> Graph<'a> {
    pub(super) fn new(
        flow: &'a VerifiedFlow,
        blocks: &'a [JitBlock],
        starts: &'a [Option<usize>],
        demand: Demand,
        cancel: &CancellationToken,
    ) -> Result<Self, ProjectionError> {
        let mut nodes = vec![Node::default(); blocks.len()];
        let incoming = predecessors(blocks, &mut nodes, cancel)?;
        // Synthetic control blocks have no decoded operations. Eliminated
        // rows contribute only the definition on the selection's hit edge.
        for (source, &start) in starts.iter().enumerate() {
            check(cancel)?;
            if let Some(index) = start {
                let ops = flow.operations(source);
                nodes[index].ops = ops.start as u32..ops.end as u32;
            }
        }
        let mut writes = Vec::new();
        for block in 0..nodes.len() {
            check(cancel)?;
            let start = writes.len();
            for at in nodes[block].ops.clone() {
                check(cancel)?;
                let op = &flow.operands.operations[at as usize];
                if demand.locals {
                    for slot in [op.temporary, op.write].into_iter().flatten() {
                        writes.push((Place::Local(slot), at));
                    }
                }
                if demand.window
                    && let Outgoing::Move(slot) = op.outgoing
                {
                    writes.push((Place::Window(slot), at));
                }
            }
            // An incoming selection may define a local on just one edge.
            // Entry has an implicit ABI predecessor even with a backedge.
            nodes[block].exit = match nodes[block].predecessors(&incoming) {
                &[pred]
                    if start == writes.len()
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
        writes.sort_unstable();
        Ok(Self {
            flow,
            blocks,
            starts,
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
        let at = self
            .writes
            .partition_point(|&item| item < (slot, end as u32));
        if let Some(&(place, ordinal)) = self.writes[..at].last()
            && place == slot
            && ordinal >= self.nodes[block].ops.start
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
        self.before(owner, self.nodes[owner].ops.end as usize, slot)
    }

    /// ABI ingress is an extra predecessor of block zero. Polling a
    /// taken backedge does not reload captures or parameters.
    fn inputs(&self, block: usize, slot: Place) -> impl Iterator<Item = Value> + '_ {
        (block == 0)
            .then_some(Value::Ingress(slot))
            .into_iter()
            .chain(self.predecessors(block).iter().map(move |&pred| {
                let pred = pred as usize;
                if let Place::Local(Slot::Scalar(local)) = slot
                    && let ScalarTerminator::Select(table) = &self.blocks[pred].terminator
                    && table.target == block
                    && table.dst.contains(&u32::from(local))
                {
                    return Value::Selected(pred);
                }
                self.exit(pred, slot)
            }))
    }
}
