//! Immutable element counts on the success edge. The base, mutable
//! contents and full-width index remain independent of a length proof.

use super::{Graph, Place, Value, check};
use crate::{
    native::scalar::{ProjectionError, constant},
    program::TypedConstant,
    verify::flow::VerifiedFlow,
    word::{DecodedInstruction, Opcode, Operands},
};
use kagari_base::cancellation::CancellationToken;
use std::collections::{HashMap, VecDeque, hash_map::Entry};

#[derive(Clone, Copy, Default, PartialEq)]
enum Fact {
    #[default]
    Pending,
    Scalar(u64),
    Array(u64),
    Unknown,
}

impl Fact {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Pending, x) | (x, Self::Pending) => x,
            (a, b) if a == b => a,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy)]
enum Transfer {
    Copy,
    Repeat,
}

#[derive(Default)]
struct State {
    fact: Fact,
    users: Vec<(Value, Transfer)>,
}

#[derive(Default)]
struct Solver {
    states: HashMap<Value, State>,
    needed: Vec<Value>,
    pending: VecDeque<Value>,
}

impl Solver {
    /// Intern before following inputs so even a cyclic parameter has
    /// exactly one equation. No graph traversal uses the Rust stack.
    fn demand(&mut self, id: Value) -> &mut State {
        match self.states.entry(id) {
            Entry::Occupied(state) => state.into_mut(),
            Entry::Vacant(state) => {
                self.needed.push(id);
                state.insert(State::default())
            }
        }
    }

    fn merge(&mut self, id: Value, input: Fact) {
        let value = self.states.get_mut(&id).expect("demanded value");
        let merged = value.fact.join(input);
        if value.fact != merged {
            value.fact = merged;
            self.pending.push_back(id);
        }
    }

    fn collect(
        &mut self,
        graph: &Graph<'_>,
        code: &[DecodedInstruction],
        constants: &[TypedConstant],
        cancel: &CancellationToken,
    ) -> Result<(), ProjectionError> {
        let mut remaining = graph.flow.work;
        while let Some(id) = self.needed.pop() {
            check(cancel)?;
            let fact = match id {
                Value::Ingress(_) => Fact::Unknown,
                Value::Parameter(block, slot) => {
                    for source in graph.inputs(block, slot) {
                        check(cancel)?;
                        // As in verification, a missed optional proof
                        // must never change admission or another body.
                        let Some(left) = remaining.checked_sub(1) else {
                            self.merge(id, Fact::Unknown);
                            break;
                        };
                        remaining = left;
                        self.demand(source).users.push((id, Transfer::Copy));
                    }
                    continue;
                }
                Value::Temporary(at) => match code[at].operands {
                    Operands::StrConcatN { count, .. } => Fact::Array(count.into()),
                    _ => Fact::Unknown,
                },
                Value::Write(at) => {
                    let op = code[at];
                    match (op.opcode, op.operands) {
                        (_, Operands::MakeArray { count, .. }) => Fact::Array(count.into()),
                        (Opcode::MoveScalar | Opcode::MoveRef, _) => {
                            self.demand(graph.read(at, 0))
                                .users
                                .push((id, Transfer::Copy));
                            continue;
                        }
                        (Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef, _) => {
                            self.demand(graph.read(at, 1))
                                .users
                                .push((id, Transfer::Repeat));
                            continue;
                        }
                        _ => constant(constants, op)
                            .map_or(Fact::Unknown, |(_, bits)| Fact::Scalar(bits)),
                    }
                }
            };
            self.merge(id, fact);
        }
        Ok(())
    }

    fn solve(&mut self, cancel: &CancellationToken) -> Result<(), ProjectionError> {
        // Register every edge before propagation. A later backedge
        // contribution can invalidate a provisional constant.
        while let Some(id) = self.pending.pop_front() {
            check(cancel)?;
            let fact = self.states[&id].fact;
            for i in 0..self.states[&id].users.len() {
                check(cancel)?;
                let (user, transfer) = self.states[&id].users[i];
                let input = match (transfer, fact) {
                    (Transfer::Copy, x) => x,
                    (Transfer::Repeat, Fact::Scalar(n)) => Fact::Array(n),
                    _ => Fact::Unknown,
                };
                self.merge(user, input);
            }
        }
        Ok(())
    }
}

pub(in crate::native) fn derive(
    flow: &VerifiedFlow,
    code: &[DecodedInstruction],
    constants: &[TypedConstant],
    cancel: &CancellationToken,
) -> Result<Vec<(usize, u16)>, ProjectionError> {
    if flow.indexed.is_empty() {
        return Ok(Vec::new());
    }
    let graph = Graph::new(flow, Place::locals, |block| flow.successors(block), cancel)?;
    let mut solver = Solver::default();
    let mut queries = Vec::with_capacity(flow.indexed.len());
    for &at in &flow.indexed {
        check(cancel)?;
        let receiver = graph.read(at, 0);
        solver.demand(receiver);
        queries.push((at, receiver));
    }
    solver.collect(&graph, code, constants, cancel)?;
    solver.solve(cancel)?;
    let mut uses = Vec::new();
    for (at, receiver) in queries {
        check(cancel)?;
        if let Fact::Array(n) = solver.states[&receiver].fact
            && let Ok(n) = u16::try_from(n)
        {
            uses.push((at, n));
        }
    }
    Ok(uses)
}
