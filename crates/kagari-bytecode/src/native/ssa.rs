//! Resolve definitions at verified ordinals, including redirected CFG edges.
//! Identities are scoped to this compilation unit. A declaration supplies
//! the exact Value or Cell type, independent of the reaching definition.

pub(super) mod arguments;
pub(super) mod extent;

use super::{check, scalar::ProjectionError};
use crate::verify::{
    flow::VerifiedFlow,
    operands::{Operation, Outgoing, Slot},
};
use kagari_base::cancellation::CancellationToken;

/// Window coordinates are independent of locals. A move has its own
/// definition at the instant its input is evaluated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Place {
    Local(Slot),
    Window(Slot),
}

impl Place {
    fn locals(op: &Operation) -> [Option<Self>; 2] {
        [op.temporary, op.write].map(|slot| slot.map(Self::Local))
    }

    fn window(op: &Operation) -> [Option<Self>; 1] {
        [match op.outgoing {
            Outgoing::Move(slot @ Slot::Scalar(_)) => Some(Self::Window(slot)),
            _ => None,
        }]
    }
}

/// An operation identity is its original decoded ordinal. A parameter
/// belongs to a block entrance, including one with a backedge to entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Value {
    Ingress(Place),
    Write(usize),
    Temporary(usize),
    Parameter(usize, Place),
}

/// Resolve a read by position within its block. Keep only actual writes
/// in the index. A pass-through block has no slot table to copy.
struct Graph<'a> {
    flow: &'a VerifiedFlow,
    predecessors: Vec<Vec<usize>>,
    /// The block supplying the complete exit state in this namespace.
    /// Transfers still name the actual predecessor of the destination.
    exits: Vec<u32>,
    writes: Vec<(Place, u32)>,
}

impl<'a> Graph<'a> {
    fn new<'e, const N: usize>(
        flow: &'a VerifiedFlow,
        definitions: impl Fn(&Operation) -> [Option<Place>; N],
        successors: impl Fn(usize) -> &'e [u32],
        cancel: &CancellationToken,
    ) -> Result<Self, ProjectionError> {
        let mut predecessors = vec![Vec::new(); flow.len()];
        for block in 0..flow.len() {
            for &next in successors(block) {
                check(cancel)?;
                let incoming = &mut predecessors[next as usize];
                if incoming.last() != Some(&block) {
                    incoming.push(block);
                }
            }
        }
        let mut writes = Vec::new();
        let mut exits = Vec::with_capacity(flow.len());
        for (block, preds) in predecessors.iter().enumerate() {
            let start = writes.len();
            for ordinal in flow.operations(block) {
                check(cancel)?;
                let op = &flow.operands.operations[ordinal];
                for slot in definitions(op).into_iter().flatten() {
                    writes.push((slot, ordinal as u32));
                }
            }
            // Entry always has ABI inputs, even with one explicit edge.
            // A forward pass can share an earlier predecessor's exit
            // without chasing cycles or assuming a loop's first value.
            let exit = match preds.as_slice() {
                &[pred] if start == writes.len() && pred < block => exits[pred],
                _ => block as u32,
            };
            exits.push(exit);
        }
        // One compact index for all queried places. Avoid an allocation
        // per slot and a table sized by the widest declared bank.
        writes.sort_unstable();
        Ok(Self {
            flow,
            predecessors,
            exits,
            writes,
        })
    }

    fn read(&self, ordinal: usize, operand: usize) -> Value {
        let block = self.flow.containing(ordinal);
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
            && ordinal as usize >= self.flow.operations(block).start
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
        let owner = self.exits[predecessor] as usize;
        self.before(owner, self.flow.operations(owner).end, slot)
    }

    /// ABI ingress is an extra predecessor of block zero. Polling a
    /// taken backedge does not reload captures or parameters.
    fn inputs(&self, block: usize, slot: Place) -> impl Iterator<Item = Value> + '_ {
        (block == 0)
            .then_some(Value::Ingress(slot))
            .into_iter()
            .chain(
                self.predecessors[block]
                    .iter()
                    .map(move |&pred| self.exit(pred, slot)),
            )
    }
}
