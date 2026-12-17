//! Unsigned intervals on successful paths. A scalar definition carries
//! its canonical bits, an array definition its immutable element count.
//! A repeat therefore transports its count without a conversion.

use super::check;
use crate::native::scalar::ProjectionError;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    jit::{
        ArrayBounds, ConstructorKind, JitBlock, JitInstruction, NativeSsa, ScalarOperand,
        ScalarTerminator,
    },
    numeric_exec::payload::operation::ScalarOperation,
};
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq)]
struct Interval {
    min: u64,
    max: u64,
}

impl Interval {
    const UNKNOWN: Self = Self {
        min: 0,
        max: u64::MAX,
    };

    fn exact(n: u64) -> Self {
        Self { min: n, max: n }
    }

    fn union(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    // BitAnd preserves canonical sign or zero extension. Its unsigned
    // carrier cannot exceed either operand, including for I64.
    fn mask(self, other: Self) -> Self {
        Self {
            min: 0,
            max: self.max.min(other.max),
        }
    }

    fn bounds(self, index: Self) -> ArrayBounds {
        if index.max < self.min {
            ArrayBounds::InRange
        } else if self.min == self.max
            && let Ok(n) = u16::try_from(self.min)
        {
            ArrayBounds::Exact(n)
        } else {
            ArrayBounds::Dynamic
        }
    }
}

/// Only demanded definitions need user lists and propagation state.
/// A parameter borrows the same column that supplies machine edges.
#[derive(Clone, Copy)]
enum Source<'a> {
    Unknown,
    Fixed(Interval),
    Copy(u32),
    Mask(u32, u32),
    Selection(&'a [i32]),
    Parameter(&'a [u32]),
    Demanded(usize),
}

/// Original array definition and its successful element count. A fused
/// concatenation creates a parts array before it defines the string.
pub(in crate::native) fn length(op: &JitInstruction) -> Option<(u32, ScalarOperand)> {
    match *op {
        JitInstruction::ArrayRepeat { dst, count, .. } => Some((dst, ScalarOperand::Slot(count))),
        JitInstruction::Construct(site) => {
            let n = match site.kind {
                ConstructorKind::RefArray => site.args.roots,
                ConstructorKind::ScalarArray => site.args.scalars.count,
                ConstructorKind::WideArray => site.args.scalars.count / 2,
                _ => return None,
            };
            Some((site.dst, ScalarOperand::Immediate(n.into())))
        }
        JitInstruction::Concat {
            temporary, args, ..
        } => Some((temporary, ScalarOperand::Immediate(args.roots.into()))),
        _ => None,
    }
}

fn source(op: &JitInstruction) -> Option<(u32, Source<'static>)> {
    match *op {
        JitInstruction::Constant { dst, bits } => Some((dst, Source::Fixed(Interval::exact(bits)))),
        JitInstruction::Copy { dst, src } | JitInstruction::CopyRoot { dst, src } => {
            Some((dst, Source::Copy(src)))
        }
        JitInstruction::Numeric {
            op: ScalarOperation::BitAnd(_),
            dst,
            lhs: ScalarOperand::Slot(lhs),
            rhs: Some(ScalarOperand::Slot(rhs)),
            ..
        } => Some((dst, Source::Mask(lhs, rhs))),
        JitInstruction::Numeric {
            op: ScalarOperation::BitAnd(_),
            dst,
            rhs: Some(ScalarOperand::Immediate(n)),
            ..
        } => Some((
            dst,
            Source::Fixed(Interval::UNKNOWN.mask(Interval::exact(n as u64))),
        )),
        _ => length(op).map(|(id, count)| {
            (
                id,
                match count {
                    ScalarOperand::Immediate(n) => Source::Fixed(Interval::exact(n as u64)),
                    ScalarOperand::Slot(src) => Source::Copy(src),
                },
            )
        }),
    }
}

#[derive(Default)]
struct State {
    interval: Option<Interval>,
    propagated: bool,
    // A copy or join propagates directly. A mask also needs its other operand.
    users: Vec<(usize, Option<usize>)>,
}

struct Solver<'a> {
    sources: Vec<Source<'a>>,
    states: Vec<State>,
    needed: Vec<(usize, Source<'a>)>,
    pending: VecDeque<usize>,
}

impl<'a> Solver<'a> {
    /// Intern before following inputs so a cyclic parameter has one equation.
    fn demand(&mut self, id: u32) -> usize {
        let source = &mut self.sources[id as usize];
        if let Source::Demanded(index) = *source {
            return index;
        }
        let index = self.states.len();
        self.states.push(State::default());
        self.needed.push((index, *source));
        *source = Source::Demanded(index);
        index
    }

    fn merge(&mut self, id: usize, input: Interval) {
        let fact = &mut self.states[id].interval;
        let merged = Some(fact.map_or(input, |old| old.union(input)));
        if *fact != merged {
            *fact = merged;
            self.pending.push_back(id);
        }
    }

    fn collect(
        &mut self,
        mut remaining: usize,
        cancel: &CancellationToken,
    ) -> Result<(), ProjectionError> {
        while let Some((id, source)) = self.needed.pop() {
            check(cancel)?;
            match source {
                Source::Unknown => self.merge(id, Interval::UNKNOWN),
                Source::Fixed(value) => self.merge(id, value),
                Source::Selection(values) => {
                    let mut range = Interval::exact(values[0] as u64);
                    for &value in &values[1..] {
                        check(cancel)?;
                        range = range.union(Interval::exact(value as u64));
                    }
                    self.merge(id, range);
                }
                Source::Parameter(inputs) => {
                    let Some(left) = remaining.checked_sub(inputs.len()) else {
                        self.merge(id, Interval::UNKNOWN);
                        continue;
                    };
                    remaining = left;
                    for &value in inputs {
                        check(cancel)?;
                        let parent = self.demand(value);
                        self.states[parent].users.push((id, None));
                    }
                }
                Source::Copy(value) => {
                    let parent = self.demand(value);
                    self.states[parent].users.push((id, None));
                }
                Source::Mask(lhs, rhs) => {
                    let a = self.demand(lhs);
                    let b = self.demand(rhs);
                    self.states[a].users.push((id, Some(b)));
                    self.states[b].users.push((id, Some(a)));
                }
                Source::Demanded(_) => unreachable!("each source is collected once"),
            }
        }
        Ok(())
    }

    fn solve(
        &mut self,
        mut remaining: usize,
        cancel: &CancellationToken,
    ) -> Result<bool, ProjectionError> {
        // Register every edge before propagation. A late backedge can
        // invalidate a provisional constant. Bound repeated widening by
        // the existing verified work and discard incomplete solutions.
        while let Some(id) = self.pending.pop_front() {
            check(cancel)?;
            let state = &mut self.states[id];
            if state.propagated {
                let Some(left) = remaining.checked_sub(state.users.len()) else {
                    return Ok(false);
                };
                remaining = left;
            }
            state.propagated = true;
            let fact = state.interval.expect("enqueued value");
            for i in 0..state.users.len() {
                check(cancel)?;
                let (user, other) = self.states[id].users[i];
                let input = if let Some(other) = other {
                    let Some(second) = self.states[other].interval else {
                        continue;
                    };
                    fact.mask(second)
                } else {
                    fact
                };
                self.merge(user, input);
            }
        }
        Ok(true)
    }
}

pub(in crate::native) fn derive(
    blocks: &mut [JitBlock],
    ssa: &NativeSsa,
    work: usize,
    cancel: &CancellationToken,
) -> Result<(), ProjectionError> {
    let mut sources = vec![Source::Unknown; ssa.homes.len()];
    for join in &ssa.joins {
        for (parameter, inputs) in join.columns() {
            check(cancel)?;
            sources[parameter as usize] = Source::Parameter(inputs);
        }
    }
    let mut accesses = Vec::new();
    for block in blocks {
        check(cancel)?;
        if let ScalarTerminator::Select(table) = &block.terminator {
            for id in table.dst {
                sources[id as usize] = Source::Selection(&table.values);
            }
        }
        for op in &mut block.instructions {
            check(cancel)?;
            if let JitInstruction::Array {
                receiver,
                index,
                bounds,
                ..
            } = op
            {
                accesses.push((bounds, *receiver, *index));
            } else if let Some((id, fact)) = source(op) {
                sources[id as usize] = fact;
            }
        }
    }
    let mut solver = Solver {
        sources,
        states: Vec::new(),
        needed: Vec::new(),
        pending: VecDeque::new(),
    };
    for &mut (_, receiver, index) in &mut accesses {
        check(cancel)?;
        solver.demand(receiver);
        solver.demand(index);
    }
    solver.collect(work, cancel)?;
    if solver.solve(work, cancel)? {
        let interval = |id: u32| {
            let Source::Demanded(index) = solver.sources[id as usize] else {
                unreachable!("queried input")
            };
            solver.states[index].interval.unwrap_or(Interval::UNKNOWN)
        };
        for (bounds, receiver, index) in accesses {
            check(cancel)?;
            *bounds = interval(receiver).bounds(interval(index));
        }
    }
    Ok(())
}
