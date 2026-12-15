//! Local definitions on the sealed CFG, before rewriting branches or calls.
//! Identities are scoped to this compilation unit. A declaration supplies
//! the exact Value or Cell type, independent of the reaching definition.

pub(super) mod extent;

use super::{check, scalar::ProjectionError};
use crate::verify::{flow::VerifiedFlow, operands::Slot};
use kagari_base::cancellation::CancellationToken;
use std::collections::HashMap;

/// An operation identity is its original decoded ordinal. A parameter
/// belongs to a block entrance, including one with a backedge to entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Value {
    Ingress(Slot),
    Write(usize),
    Temporary(usize),
    Parameter(usize, Slot),
}

/// Resolve a read by position within its block. Keep only actual writes
/// in the index. A pass-through block has no slot table to copy.
struct Graph<'a> {
    flow: &'a VerifiedFlow,
    predecessors: Vec<Vec<usize>>,
    writes: HashMap<Slot, Vec<usize>>,
}

impl<'a> Graph<'a> {
    fn new(flow: &'a VerifiedFlow, cancel: &CancellationToken) -> Result<Self, ProjectionError> {
        let mut predecessors = vec![Vec::new(); flow.len()];
        let mut writes = HashMap::<Slot, Vec<usize>>::new();
        for block in 0..flow.len() {
            for &next in flow.successors(block) {
                check(cancel)?;
                predecessors[next as usize].push(block);
            }
            for ordinal in flow.operations(block) {
                check(cancel)?;
                let op = &flow.operands.operations[ordinal];
                for slot in [op.temporary, op.write].into_iter().flatten() {
                    writes.entry(slot).or_default().push(ordinal);
                }
            }
        }
        Ok(Self {
            flow,
            predecessors,
            writes,
        })
    }

    fn read(&self, ordinal: usize, operand: usize) -> Value {
        let block = self.flow.containing(ordinal);
        let slot =
            self.flow.operands.operations[ordinal].reads[operand].expect("verified local input");
        self.before(block, ordinal, slot)
    }

    fn before(&self, block: usize, end: usize, slot: Slot) -> Value {
        if let Some(writes) = self.writes.get(&slot) {
            let at = writes.partition_point(|&ordinal| ordinal < end);
            if let Some(&ordinal) = writes[..at].last()
                && ordinal >= self.flow.operations(block).start
            {
                return if self.flow.operands.operations[ordinal].write == Some(slot) {
                    Value::Write(ordinal)
                } else {
                    Value::Temporary(ordinal)
                };
            }
        }
        Value::Parameter(block, slot)
    }

    /// ABI ingress is an extra predecessor of block zero. Polling a
    /// taken backedge does not reload captures or parameters.
    fn inputs(&self, block: usize, slot: Slot) -> impl Iterator<Item = Value> + '_ {
        (block == 0)
            .then_some(Value::Ingress(slot))
            .into_iter()
            .chain(
                self.predecessors[block]
                    .iter()
                    .map(move |&pred| self.before(pred, self.flow.operations(pred).end, slot)),
            )
    }
}
