//! Immutable extents for indexed uses without a unique constructor binding.
//! Borrow the verifier's successful edges and complete local writes. Only
//! the final use facts survive verification, including for stripped code.

use super::array_receiver;
use crate::{
    program::SlotType,
    verify::{
        Budget, VerifyError,
        flow::{Cfg, Step},
    },
    word::{DecodedInstruction, Opcode, Operands},
};
use std::collections::{HashMap, VecDeque};

/// A copied reference names its source definition. Rebinding either slot
/// changes subsequent reads only. An unknown input still participates in joins.
#[derive(Clone, Copy)]
enum Value {
    Literal(u16),
    Parameter(usize),
    Unknown,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Extent {
    #[default]
    Pending,
    Exact(u16),
    Unknown,
}

impl Extent {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Pending, x) | (x, Self::Pending) => x,
            (a, b) if a == b => a,
            _ => Self::Unknown,
        }
    }
}

#[derive(Default)]
struct Block {
    predecessors: Vec<usize>,
    /// Last definition in this block. A missing slot passes through.
    values: HashMap<u32, Value>,
}

struct Parameter {
    block: usize,
    slot: u32,
    extent: Extent,
    users: Vec<usize>,
}

#[derive(Default)]
struct Graph {
    blocks: Vec<Block>,
    params: Vec<Parameter>,
    pending: VecDeque<usize>,
}

impl Graph {
    /// Lookup happens in program order during construction, and at block
    /// exits after construction. Intern the parameter before visiting inputs
    /// so cycles and arbitrarily deep graphs need no Rust recursion.
    fn read(&mut self, block: usize, slot: u32) -> Value {
        *self.blocks[block].values.entry(slot).or_insert_with(|| {
            if block == 0 {
                return Value::Unknown;
            }
            let id = self.params.len();
            self.params.push(Parameter {
                block,
                slot,
                extent: Extent::Pending,
                users: Vec::new(),
            });
            Value::Parameter(id)
        })
    }

    fn update(&mut self, id: usize, input: Extent) {
        let p = &mut self.params[id];
        let merged = p.extent.join(input);
        if merged != p.extent {
            p.extent = merged;
            self.pending.push_back(id);
        }
    }

    fn solve(&mut self, budget: &Budget<'_>, mut work: usize) -> Result<(), VerifyError> {
        // Bound predecessor expansion by this body's own flow work.
        // A missed proof must never change admission or consume another
        // function's budget.
        let mut id = 0;
        while id < self.params.len() {
            let Parameter { block, slot, .. } = self.params[id];
            for edge in 0..self.blocks[block].predecessors.len() {
                budget.check()?;
                let Some(left) = work.checked_sub(1) else {
                    // Other parameters and same-block reads can still be exact.
                    self.update(id, Extent::Unknown);
                    break;
                };
                work = left;
                let pred = self.blocks[block].predecessors[edge];
                match self.read(pred, slot) {
                    Value::Unknown => {
                        self.update(id, Extent::Unknown);
                        break;
                    }
                    Value::Literal(n) => self.update(id, Extent::Exact(n)),
                    Value::Parameter(source) if source != id => {
                        self.params[source].users.push(id);
                    }
                    Value::Parameter(_) => {}
                }
            }
            id += 1;
        }
        // Each parameter can move only from pending to exact to unknown.
        // Include edges discovered after the first incoming literal.
        while let Some(id) = self.pending.pop_front() {
            let extent = self.params[id].extent;
            for at in 0..self.params[id].users.len() {
                budget.check()?;
                self.update(self.params[id].users[at], extent);
            }
        }
        Ok(())
    }
}

pub(super) fn derive(
    refs: &[SlotType],
    code: &[DecodedInstruction],
    steps: &[Step],
    flow: &Cfg,
    budget: &Budget<'_>,
    needs_extent: impl Fn(u32) -> bool,
) -> Result<Vec<(usize, u16)>, VerifyError> {
    let mut graph = Graph::default();
    graph.blocks.resize_with(flow.block_count(), Block::default);
    let mut uses = Vec::new();
    for (block, range) in flow.reachable() {
        for next in steps[range.end - 1].control.successors(range.end) {
            budget.check()?;
            graph.blocks[flow.block_index(next)]
                .predecessors
                .push(block);
        }
        for ordinal in range {
            budget.check()?;
            let op = code[ordinal];
            if let Some(root) = array_receiver(op)
                && needs_extent(root)
            {
                uses.push((ordinal, graph.read(block, root)));
            }
            let effect = &steps[ordinal].effect;
            let array = |&slot: &u32| {
                refs.get(slot as usize)
                    .and_then(SlotType::array_element)
                    .is_some()
            };
            if let Some(slot) = effect.temporary_write.filter(array) {
                graph.blocks[block].values.insert(slot, Value::Unknown);
            }
            if let Some(slot) = effect.write.filter(array) {
                let value = match (op.opcode, op.operands) {
                    // The Array word form admits a 16-bit count. Dynamic
                    // repetition has a separate, full-width operand.
                    (_, Operands::MakeArray { count, .. }) => Value::Literal(count as u16),
                    (Opcode::MoveRef, Operands::Ab { b, .. }) => graph.read(block, b),
                    _ => Value::Unknown,
                };
                graph.blocks[block].values.insert(slot, value);
            }
        }
    }
    graph.solve(budget, flow.work)?;
    let mut facts = Vec::new();
    for (ordinal, value) in uses {
        budget.check()?;
        let extent = match value {
            Value::Literal(n) => Extent::Exact(n),
            Value::Unknown => continue,
            Value::Parameter(id) => graph.params[id].extent,
        };
        if let Extent::Exact(n) = extent {
            facts.push((ordinal, n));
        }
    }
    Ok(facts)
}
