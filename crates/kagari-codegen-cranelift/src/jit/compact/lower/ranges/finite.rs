//! Refine loop-carried intervals after convergence. A successful checked
//! step with a strictly signed delta bounds the number of consecutive
//! traversals of the same edge. The other edge supplies fresh seeds.

use super::{Facts, Interval};
use cranelift_codegen::{
    entity::SecondaryMap,
    ir::{
        Block, DataFlowGraph, Function, InstructionData, Opcode, Value, ValueDef,
        types::{I32, I64},
    },
};

// One entry per block parameter. Keep actual edge order across all columns,
// including both arms of a branch to the same destination.
#[derive(Clone, Copy, Default)]
enum Sources {
    #[default]
    Unseen,
    One(Value),
    Two([Value; 2]),
    Uniform(Value),
    Other,
}

impl Sources {
    fn add(&mut self, incoming: Option<Value>) {
        *self = match (*self, incoming) {
            (Self::Unseen, Some(x)) => Self::One(x),
            (Self::One(a), Some(b)) => Self::Two([a, b]),
            (old, Some(v)) if old.forward() == Some(v) => Self::Uniform(v),
            _ => Self::Other,
        };
    }

    fn forward(self) -> Option<Value> {
        match self {
            Self::One(x) | Self::Uniform(x) => Some(x),
            Self::Two([a, b]) if a == b => Some(a),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Inputs(SecondaryMap<Value, Sources>);

struct Shift {
    base: Value,
    lo: i128,
    hi: i128,
}

impl Inputs {
    pub(super) fn record(&mut self, dfg: &DataFlowGraph, data: InstructionData) {
        for edge in data.branch_destination(&dfg.jump_tables, &dfg.exception_tables) {
            let params = dfg.block_params(edge.block(&dfg.value_lists));
            for (&param, arg) in params.iter().zip(edge.args(&dfg.value_lists)) {
                self.0[param].add(arg.as_value());
            }
        }
    }

    // A join forwards a header value only when every edge supplies that
    // exact SSA value. A failed speculation can supply an unrelated result.
    fn shift(
        &self,
        dfg: &DataFlowGraph,
        facts: &Facts,
        header: Block,
        source: Value,
    ) -> Option<Shift> {
        let parameter = |arg| {
            [Some(arg), self.0[arg].forward()]
                .into_iter()
                .flatten()
                .find(|&v| matches!(dfg.value_def(v), ValueDef::Param(b, _) if b == header))
        };
        if let Some(base) = parameter(source) {
            return Some(Shift { base, lo: 0, hi: 0 });
        }
        let ValueDef::Result(op, 0) = dfg.value_def(source) else {
            return None;
        };
        let InstructionData::Binary {
            opcode,
            args: [x, y],
        } = dfg.insts[op]
        else {
            return None;
        };
        let (base, delta) = match opcode {
            Opcode::SaddOverflow if parameter(x).is_none() => (parameter(y)?, facts[x]),
            Opcode::SaddOverflow | Opcode::SsubOverflow => (parameter(x)?, facts[y]),
            _ => return None,
        };
        if delta == Interval::EMPTY {
            return None;
        }
        let (lo, hi) = (i128::from(delta.lo), i128::from(delta.hi));
        let (lo, hi) = if opcode == Opcode::SsubOverflow {
            (-hi, -lo)
        } else {
            (lo, hi)
        };
        Some(Shift { base, lo, hi })
    }

    pub(super) fn refine(&self, func: &Function, facts: &mut Facts) {
        let dfg = &func.dfg;
        for block in &func.layout {
            let params = dfg.block_params(block);
            if params.len() < 2 {
                continue;
            }
            for edge in 0..2 {
                let limit = params
                    .iter()
                    .filter_map(|&p| {
                        let Sources::Two(args) = self.0[p] else {
                            return None;
                        };
                        if !matches!(dfg.value_type(p), I32 | I64) {
                            return None;
                        }
                        let step = self.shift(dfg, facts, block, args[edge])?;
                        let progress = step.lo.max(-step.hi);
                        let span = i128::from(facts[p].hi) - i128::from(facts[p].lo);
                        (step.base == p && progress > 0 && span >= 0).then(|| span / progress)
                    })
                    .min();
                let Some(limit) = limit else { continue };
                for &p in params {
                    if matches!(dfg.value_type(p), I32 | I64)
                        && let Some(bounds) = self.cycle(dfg, facts, block, p, edge, limit)
                    {
                        facts[p] = bounds;
                    }
                }
            }
        }
        for (param, inputs) in self.0.iter() {
            if let Some(source) = inputs.forward() {
                let lo = facts[param].lo.max(facts[source].lo);
                let hi = facts[param].hi.min(facts[source].hi);
                if lo <= hi {
                    facts[param] = Interval { lo, hi };
                }
            }
        }
    }

    // Follow one cycle of copies and additions. At depth k any value is
    // one seed plus k deltas, each in [lo, hi]. Include k = 0. The final
    // operation, even on a failing or exiting iteration, is still checked
    // against the refined *input* range by simplify_overflow.
    fn cycle(
        &self,
        dfg: &DataFlowGraph,
        facts: &Facts,
        block: Block,
        start: Value,
        edge: usize,
        limit: i128,
    ) -> Option<Interval> {
        let mut current = start;
        let mut seeds = Interval::EMPTY;
        let (mut lo, mut hi) = (0i128, 0i128);
        // Limit work per parameter, independently of the number of trips.
        for _ in 0..8 {
            let Sources::Two(args) = self.0[current] else {
                return None;
            };
            let seed = facts[args[1 - edge]];
            if seed == Interval::EMPTY {
                return None;
            }
            seeds.merge(seed);
            let step = self.shift(dfg, facts, block, args[edge])?;
            lo = lo.min(step.lo);
            hi = hi.max(step.hi);
            current = step.base;
            if current == start {
                // At most 2^64 - 1 steps of magnitude at most 2^63,
                // plus one signed 64-bit seed, fit in signed i128.
                let mut range = facts[start];
                range.lo = i128::from(range.lo).max(i128::from(seeds.lo) + limit * lo) as i64;
                range.hi = i128::from(range.hi).min(i128::from(seeds.hi) + limit * hi) as i64;
                return (range.lo <= range.hi).then_some(range);
            }
        }
        None
    }
}
