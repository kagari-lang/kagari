//! Unsigned ranges on the success edge. The receiver and index must
//! independently establish the comparison for this exact access.

use super::{Graph, Value, check};
use crate::{
    native::scalar::{ProjectionError, constant},
    program::TypedConstant,
    word::{
        DecodedInstruction, Opcode, Operands,
        numeric::{RightOperand, scalar_operation},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    jit::{ArrayBounds, ScalarTerminator},
    numeric_exec::payload::operation::ScalarOperation,
};
use std::collections::{HashMap, VecDeque, hash_map::Entry};

/// Inclusive canonical carrier bounds, before any index narrowing.
#[derive(Clone, Copy, PartialEq)]
struct Interval {
    min: u64,
    max: u64,
}

impl Interval {
    fn exact(n: u64) -> Self {
        Self { min: n, max: n }
    }

    fn union(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Fact {
    #[default]
    Pending,
    Scalar(Interval),
    Array(Interval),
    Unknown,
}

impl Fact {
    fn upper(self) -> u64 {
        match self {
            Self::Scalar(range) => range.max,
            _ => u64::MAX,
        }
    }

    // On success BitAnd preserves either canonical extension, so its
    // unsigned carrier cannot exceed either operand, including for I64.
    fn bit_and(self, other: Self) -> Self {
        if self == Self::Pending || other == Self::Pending {
            return Self::Pending;
        }
        Self::Scalar(Interval {
            min: 0,
            max: self.upper().min(other.upper()),
        })
    }

    fn bounds(self, index: Self) -> ArrayBounds {
        let Self::Array(length) = self else {
            return ArrayBounds::Dynamic;
        };
        if index.upper() < length.min {
            ArrayBounds::InRange
        } else if length.min == length.max
            && let Ok(n) = u16::try_from(length.min)
        {
            ArrayBounds::Exact(n)
        } else {
            ArrayBounds::Dynamic
        }
    }

    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Pending, x) | (x, Self::Pending) => x,
            (Self::Scalar(a), Self::Scalar(b)) => Self::Scalar(a.union(b)),
            (Self::Array(a), Self::Array(b)) => Self::Array(a.union(b)),
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy)]
enum Transfer {
    Copy,
    Repeat,
    BitAnd(Value),
}

#[derive(Default)]
struct State {
    fact: Fact,
    propagated: bool,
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
                Value::Selected(pred, _) => {
                    let ScalarTerminator::Select(table) = &graph.blocks[pred].terminator else {
                        unreachable!("selection result")
                    };
                    let mut range = Interval::exact(table.values[0] as u64);
                    for &value in &table.values[1..] {
                        check(cancel)?;
                        range = range.union(Interval::exact(value as u64));
                    }
                    Fact::Scalar(range)
                }
                Value::Temporary(at) => match code[at].operands {
                    Operands::StrConcatN { count, .. } => {
                        Fact::Array(Interval::exact(count.into()))
                    }
                    _ => Fact::Unknown,
                },
                Value::Write(at) => {
                    let op = code[at];
                    match (op.opcode, op.operands) {
                        (_, Operands::MakeArray { count, .. }) => {
                            Fact::Array(Interval::exact(count.into()))
                        }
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
                        _ => {
                            if let Some((_, bits)) = constant(constants, op) {
                                Fact::Scalar(Interval::exact(bits))
                            } else if let Some(numeric) = scalar_operation(op)
                                && let ScalarOperation::BitAnd(_) = numeric.op
                            {
                                match numeric.rhs.expect("binary input") {
                                    RightOperand::Immediate(n) => Fact::Unknown
                                        .bit_and(Fact::Scalar(Interval::exact(n as u64))),
                                    RightOperand::Slot(_) => {
                                        let lhs = graph.read(at, 0);
                                        let rhs = graph.read(at, 1);
                                        self.demand(lhs).users.push((id, Transfer::BitAnd(rhs)));
                                        self.demand(rhs).users.push((id, Transfer::BitAnd(lhs)));
                                        continue;
                                    }
                                }
                            } else {
                                Fact::Unknown
                            }
                        }
                    }
                }
            };
            self.merge(id, fact);
        }
        Ok(())
    }

    fn solve(&mut self, work: usize, cancel: &CancellationToken) -> Result<bool, ProjectionError> {
        // Register every edge before propagation. A later backedge
        // contribution can invalidate a provisional constant.
        // Each dependency can propagate once for free. Bound repeated
        // widening by the function's existing flow work. A partially
        // solved interval must never be consumed as a proof.
        let mut remaining = work;
        while let Some(id) = self.pending.pop_front() {
            check(cancel)?;
            let state = self.states.get_mut(&id).expect("pending value");
            if state.propagated {
                let Some(left) = remaining.checked_sub(state.users.len()) else {
                    return Ok(false);
                };
                remaining = left;
            }
            state.propagated = true;
            let fact = state.fact;
            for i in 0..self.states[&id].users.len() {
                check(cancel)?;
                let (user, transfer) = self.states[&id].users[i];
                let input = match (transfer, fact) {
                    (Transfer::Copy, x) => x,
                    (Transfer::Repeat, Fact::Scalar(n)) => Fact::Array(n),
                    (Transfer::BitAnd(other), x) => x.bit_and(self.states[&other].fact),
                    _ => Fact::Unknown,
                };
                self.merge(user, input);
            }
        }
        Ok(true)
    }
}

/// Stable until unused stages are removed. Folding can change both
/// the order of blocks and the number of instructions before a use.
pub(in crate::native) struct Access {
    pub(in crate::native) at: usize,
    pub(in crate::native) instruction: usize,
}

pub(in crate::native) fn derive(
    graph: &Graph<'_>,
    accesses: &[Access],
    code: &[DecodedInstruction],
    constants: &[TypedConstant],
    cancel: &CancellationToken,
) -> Result<Vec<(usize, usize, ArrayBounds)>, ProjectionError> {
    let mut solver = Solver::default();
    let mut queries = Vec::with_capacity(accesses.len());
    for access in accesses {
        check(cancel)?;
        let receiver = graph.read(access.at, 0);
        let index = graph.read(access.at, 1);
        solver.demand(receiver);
        solver.demand(index);
        queries.push((access, receiver, index));
    }
    solver.collect(graph, code, constants, cancel)?;
    if !solver.solve(graph.flow.work, cancel)? {
        return Ok(Vec::new());
    }
    let mut uses = Vec::new();
    for (access, receiver, index) in queries {
        check(cancel)?;
        let bounds = solver.states[&receiver]
            .fact
            .bounds(solver.states[&index].fact);
        if bounds != ArrayBounds::Dynamic {
            uses.push((graph.block(access.at), access.instruction, bounds));
        }
    }
    Ok(uses)
}
