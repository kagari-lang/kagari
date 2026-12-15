//! Bounded scalar facts on the finalized SSA graph, including guarded
//! substitutions and their ordinary fallback edges. No fact survives compilation.

mod finite;
#[cfg(test)]
mod tests;

use self::finite::Inputs;
use super::check_cancel;
use cranelift_codegen::{
    Context,
    cursor::{Cursor, FuncCursor},
    entity::SecondaryMap,
    ir::{
        Block, BlockCall, DataFlowGraph, Function, Inst, InstBuilder, InstructionData, Opcode,
        Type, Value, ValueDef,
        condcodes::{CondCode, IntCC},
        types::{F32, F64, I32, I64},
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_types::arithmetic::IntegerBinaryOp;

// Keep temporary storage and repeated scans bounded. Incomplete analysis
// is discarded, including any apparent proof from the first loop iteration.
const MAX_ENTITIES: usize = 8192;
const MAX_SCANS: usize = 8;

type Facts = SecondaryMap<Value, Interval>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Interval {
    pub(super) lo: i64,
    pub(super) hi: i64,
}

impl Interval {
    pub(super) const EMPTY: Self = Self {
        lo: i64::MAX,
        hi: i64::MIN,
    };

    fn full(ty: Type) -> Self {
        if ty == I32 {
            Self {
                lo: i64::from(i32::MIN),
                hi: i64::from(i32::MAX),
            }
        } else {
            Self {
                lo: i64::MIN,
                hi: i64::MAX,
            }
        }
    }

    pub(super) fn constant(ty: Type, bits: i64) -> Self {
        let value = if ty == I32 {
            i64::from(bits as i32)
        } else {
            bits
        };
        Self {
            lo: value,
            hi: value,
        }
    }

    pub(super) fn merge(&mut self, incoming: Self) -> bool {
        if incoming.lo > incoming.hi {
            return false;
        }
        let old = *self;
        self.lo = self.lo.min(incoming.lo);
        self.hi = self.hi.max(incoming.hi);
        *self != old
    }

    pub(super) fn exact_i32(self, op: IntegerBinaryOp, rhs: Self) -> Option<Self> {
        let op = match op {
            IntegerBinaryOp::Add => Opcode::Iadd,
            IntegerBinaryOp::Sub => Opcode::Isub,
            IntegerBinaryOp::Mul => Opcode::Imul,
            _ => return None,
        };
        let result = self.arithmetic(op, rhs, Self::full(I32));
        result.fits.then_some(result.values)
    }

    // Exact even for i64 × i64. The check on this operation sees both
    // mathematical endpoints before restricting the result for later uses.
    fn arithmetic(self, op: Opcode, rhs: Self, domain: Self) -> Arithmetic {
        let (a, b) = (i128::from(self.lo), i128::from(self.hi));
        let (x, y) = (i128::from(rhs.lo), i128::from(rhs.hi));
        let (lo, hi) = match op {
            Opcode::SaddOverflow | Opcode::Iadd => (a + x, b + y),
            Opcode::SsubOverflow | Opcode::Isub => (a - y, b - x),
            Opcode::SmulOverflow | Opcode::Imul => {
                let ends = [a * x, a * y, b * x, b * y];
                (*ends.iter().min().unwrap(), *ends.iter().max().unwrap())
            }
            _ => {
                return Arithmetic {
                    values: domain,
                    fits: false,
                };
            }
        };
        let (min, max) = (i128::from(domain.lo), i128::from(domain.hi));
        let fits = min <= lo && hi <= max;
        let checked = matches!(
            op,
            Opcode::SaddOverflow | Opcode::SsubOverflow | Opcode::SmulOverflow
        );
        let values = if fits || (checked && lo <= max && min <= hi) {
            Self {
                lo: lo.max(min) as i64,
                hi: hi.min(max) as i64,
            }
        } else {
            // A wrap may cross the signed discontinuity. Also decline
            // to reason from an operation with no successful result.
            domain
        };
        Arithmetic { values, fits }
    }
}

struct Arithmetic {
    values: Interval,
    fits: bool,
}

#[derive(Default, Clone, Copy)]
enum Incoming {
    #[default]
    Unseen,
    Brif(Inst, bool),
    Other,
}

fn prepare_edges(func: &mut Function) -> Option<SecondaryMap<Block, Incoming>> {
    let dfg = &func.dfg;
    if dfg.num_values().max(dfg.num_insts()).max(dfg.num_blocks()) > MAX_ENTITIES {
        return None;
    }
    // One jump table can carry many more arguments than the instruction count.
    let mut incoming = SecondaryMap::with_capacity(dfg.num_blocks());
    incoming[func.layout.entry_block()?] = Incoming::Other;
    let mut remaining = MAX_ENTITIES;
    let mut candidate = false;
    for block in &func.layout {
        for inst in func.layout.block_insts(block) {
            let data = &dfg.insts[inst];
            candidate |= matches!(
                data.opcode(),
                Opcode::BrTable
                    | Opcode::SaddOverflow
                    | Opcode::SsubOverflow
                    | Opcode::SmulOverflow
                    | Opcode::Srem
                    | Opcode::Urem
                    | Opcode::Fadd
            ) || matches!(
                data,
                InstructionData::IntCompare {
                    cond: IntCC::UnsignedLessThan,
                    ..
                }
            );
            if data.opcode().is_branch() {
                for (index, edge) in data
                    .branch_destination(&dfg.jump_tables, &dfg.exception_tables)
                    .iter()
                    .enumerate()
                {
                    remaining = remaining.checked_sub(1 + edge.len(&dfg.value_lists))?;
                    let entry = &mut incoming[edge.block(&dfg.value_lists)];
                    *entry = match (*entry, data.opcode()) {
                        (Incoming::Unseen, Opcode::Brif) => Incoming::Brif(inst, index == 0),
                        _ => Incoming::Other,
                    };
                }
            }
        }
    }
    // Thread empty latches before arithmetic rewriting. Wrapping loops
    // can benefit even if there is no range proof to attempt.
    func.dfg.resolve_all_aliases();
    for (block, &entry) in incoming.iter() {
        if let Incoming::Brif(branch, true) = entry
            && let Some(back) = carried_jump(func, block)
        {
            // Every operand is available at the sole predecessor. This latch
            // has no live definitions, and its successor already had a
            // Jump predecessor, so it cannot have a stale branch fact.
            let direct = back.deep_clone(&mut func.dfg.value_lists);
            let InstructionData::Brif { blocks, .. } = &mut func.dfg.insts[branch] else {
                unreachable!()
            };
            blocks[0] = direct;
            func.layout.remove_block_and_insts(block);
        }
    }
    candidate.then_some(incoming)
}

// The copy-only latch becomes a critical edge. Cranelift can place its
// parallel copies next to the branch. Never bypass a poll or an effect.
fn carried_jump(func: &Function, block: Block) -> Option<BlockCall> {
    if !func.dfg.block_params(block).is_empty() || func.layout.is_cold(block) {
        return None;
    }
    let mut insts = func.layout.block_insts(block);
    let InstructionData::Jump { destination, .. } = func.dfg.insts[insts.next()?] else {
        return None;
    };
    // A carried parameter of the destination identifies a back edge
    // without a layout convention or a separate loop tree.
    let dfg = &func.dfg;
    let header = destination.block(&dfg.value_lists);
    let carried = destination
        .args(&dfg.value_lists)
        .filter_map(|arg| arg.as_value())
        .any(|v| matches!(dfg.value_def(v), ValueDef::Param(b, _) if b == header));
    (carried && insts.next().is_none()).then_some(destination)
}

/// Run once on the finalized graph before general CLIF optimization.
/// Only `BodyLowering::arithmetic` emits signed overflow operations.
/// Its fresh success block dominates every use of the numeric result.
/// A trap or speculative miss never sees that result. Therefore later
/// users of a checked result can intersect its range with the domain.
/// The overflow flag itself gets no such restriction.
///
/// Returns true if the graph fit the work budget and the facts converged.
pub(super) fn simplify(
    func: &mut Function,
    cancel: &CancellationToken,
) -> Result<bool, BackendCompileError> {
    let Some(incoming) = prepare_edges(func) else {
        return Ok(false);
    };
    let mut facts = Facts::with_default(Interval::EMPTY);
    facts.resize(func.dfg.num_values());
    let entry = func.layout.entry_block().expect("finalized entry");
    for &param in func.dfg.block_params(entry) {
        facts[param] = Interval::full(func.dfg.value_type(param));
    }
    for _ in 0..MAX_SCANS {
        let mut changed = false;
        for block in &func.layout {
            check_cancel(cancel)?;
            for inst in func.layout.block_insts(block) {
                let dfg = &func.dfg;
                let data = dfg.insts[inst];
                for (index, &result) in dfg.inst_results(inst).iter().enumerate() {
                    let ty = dfg.value_type(result);
                    let next = if index == 0 && matches!(ty, I32 | I64 | F32 | F64) {
                        evaluate(dfg, &facts, data, ty)
                    } else {
                        Interval::full(ty)
                    };
                    changed |= facts[result].merge(next);
                }
                if data.opcode().is_branch() {
                    changed |= propagate(dfg, &mut facts, data, incoming[block]);
                }
            }
        }
        if !changed {
            rewrite(func, &mut facts, &incoming);
            return Ok(true);
        }
    }
    Ok(false)
}

fn evaluate(dfg: &DataFlowGraph, facts: &Facts, data: InstructionData, ty: Type) -> Interval {
    let full = Interval::full(ty);
    match data {
        // Float facts describe the *bits*. Propagate constants through
        // block parameters, without evaluating any float arithmetic.
        InstructionData::LoadNoOffset {
            opcode: Opcode::Bitcast,
            arg,
            ..
        } if matches!((ty, dfg.value_type(arg)), (F32, I32) | (F64, I64)) => facts[arg],
        InstructionData::UnaryImm {
            opcode: Opcode::Iconst,
            imm,
        } => Interval::constant(ty, imm.bits()),
        InstructionData::Unary {
            opcode: Opcode::Ireduce,
            arg,
        } if dfg.value_type(arg) == I64 => {
            let x = facts[arg];
            if x.lo == x.hi {
                Interval::constant(ty, x.lo)
            } else if x.lo >= full.lo && x.hi <= full.hi {
                x
            } else {
                full
            }
        }
        InstructionData::Unary {
            opcode: Opcode::Sextend,
            arg,
        } if dfg.value_type(arg) == I32 => facts[arg],
        InstructionData::Binary {
            opcode,
            args: [lhs, rhs],
        } => {
            let (x, y) = (facts[lhs], facts[rhs]);
            if x == Interval::EMPTY || y == Interval::EMPTY {
                return Interval::EMPTY;
            }
            match opcode {
                Opcode::Srem if y.lo > 0 => Interval {
                    lo: if x.lo < 0 { 1 - y.hi } else { 0 },
                    hi: y.hi - 1,
                },
                Opcode::Band if y.lo >= 0 => Interval { lo: 0, hi: y.hi },
                Opcode::Bor | Opcode::Bxor if x.lo >= 0 && y.lo >= 0 => {
                    // Neither operation can set bits above both operands.
                    let end = (x.hi.max(y.hi) as u64 + 1).next_power_of_two();
                    Interval {
                        lo: 0,
                        hi: (end - 1) as i64,
                    }
                }
                _ => x.arithmetic(opcode, y, full).values,
            }
        }
        _ => full,
    }
}

fn comparison(dfg: &DataFlowGraph, branch: InstructionData) -> Option<(IntCC, [Value; 2])> {
    if let InstructionData::Brif { arg, .. } = branch
        && let ValueDef::Result(test, 0) = dfg.value_def(arg)
        && let InstructionData::IntCompare {
            opcode: Opcode::Icmp,
            cond,
            args,
        } = dfg.insts[test]
    {
        Some((cond, args))
    } else {
        None
    }
}

// Iterate actual BlockCalls. A branch can target the same block twice with
// different arguments. A call result, restart or unguarded entry cannot
// inherit a restriction from another edge.
fn propagate(
    dfg: &DataFlowGraph,
    facts: &mut Facts,
    data: InstructionData,
    incoming: Incoming,
) -> bool {
    // A loop can reach its header via a separate back-edge jump.
    // Only a unique true predecessor carries the guard through that jump.
    let branch = match (data.opcode(), incoming) {
        (Opcode::Jump, Incoming::Brif(parent, true)) => dfg.insts[parent],
        _ => data,
    };
    let guard = match comparison(dfg, branch) {
        Some((IntCC::SignedLessThan, [lhs, rhs])) => Some((lhs, facts[rhs].hi.saturating_sub(1))),
        _ => None,
    };
    let mut changed = false;
    let edges = data.branch_destination(&dfg.jump_tables, &dfg.exception_tables);
    for (index, edge) in edges.iter().enumerate() {
        let params = dfg.block_params(edge.block(&dfg.value_lists));
        for (&param, arg) in params.iter().zip(edge.args(&dfg.value_lists)) {
            let full = Interval::full(dfg.value_type(param));
            let source = arg.as_value();
            let mut incoming = source.map_or(full, |v| facts[v]);
            if incoming == Interval::EMPTY {
                continue;
            }
            // After one expansion widen a growing endpoint, then apply only
            // this edge's bound. For i < n, i + 1 remains safe even if n is
            // unconstrained. Neither the exit nor the first step assumes it.
            let current = facts[param];
            // Forwarding another block parameter cannot create a new
            // endpoint. Widen at producers, never at copies of their join.
            // A new singleton can be a literal arm of a multi-way join.
            // Widen only once the source interval itself grows.
            // Cycles that fail to stabilize still lose the entire proof.
            if current.lo < current.hi
                && incoming.lo < incoming.hi
                && source.is_some_and(|v| matches!(dfg.value_def(v), ValueDef::Result(..)))
            {
                if incoming.lo < current.lo {
                    incoming.lo = full.lo;
                }
                if incoming.hi > current.hi {
                    incoming.hi = full.hi;
                }
            }
            if index == 0
                && let Some((lhs, bound)) = guard
                && source == Some(lhs)
            {
                incoming.hi = incoming.hi.min(bound);
            }
            changed |= facts[param].merge(incoming);
        }
    }
    changed
}

fn rewrite(func: &mut Function, facts: &mut Facts, incoming: &SecondaryMap<Block, Incoming>) {
    let mut inputs = Inputs::default();
    let mut uses = SecondaryMap::<Value, u8>::with_capacity(func.dfg.num_values());
    let mut candidates = Vec::new();
    for block in &func.layout {
        for inst in func.layout.block_insts(block) {
            let data = func.dfg.insts[inst];
            if data.opcode().is_branch() {
                inputs.record(&func.dfg, data);
            }
            for v in func.dfg.inst_values(inst) {
                uses[v] = uses[v].saturating_add(1);
            }
            if matches!(
                data.opcode(),
                Opcode::Brif | Opcode::BrTable | Opcode::Srem | Opcode::Fadd | Opcode::Icmp
            ) {
                candidates.push(inst);
            }
        }
    }
    inputs.refine(func, facts);
    for inst in candidates {
        match func.dfg.insts[inst] {
            InstructionData::BranchTable { .. } => {
                fold_table(func, facts, inst);
            }
            InstructionData::Binary {
                opcode: Opcode::Fadd,
                args: [x, y],
            } => {
                for (term, other) in [(x, y), (y, x)] {
                    if uses[term] == 1
                        && let Some(value) = negated(&func.dfg, facts, term)
                    {
                        func.replace(inst).fsub(other, value);
                        break;
                    }
                }
            }
            InstructionData::Binary {
                opcode: Opcode::Srem,
                args: [lhs, rhs],
            } => {
                let (x, y) = (facts[lhs], facts[rhs]);
                if !matches!(func.dfg.value_type(lhs), I32 | I64)
                    || x == Interval::EMPTY
                    || y == Interval::EMPTY
                    || x.lo < 0
                    || y.lo <= 0
                {
                    continue;
                }
                if x.hi < y.lo {
                    let result = func.dfg.first_result(inst);
                    func.dfg.clear_results(inst);
                    func.dfg.change_to_alias(result, lhs);
                    func.layout.remove_inst(inst);
                } else if y.lo == y.hi && (y.lo as u64).is_power_of_two() {
                    func.replace(inst).band_imm_u(lhs, y.lo - 1);
                } else {
                    func.replace(inst).urem(lhs, rhs);
                }
            }
            InstructionData::IntCompare {
                args: [a, b],
                cond: cond @ (IntCC::Equal | IntCC::NotEqual),
                ..
            } => {
                let zero = Interval { lo: 0, hi: 0 };
                let (value, other) = if facts[b] == zero { (a, b) } else { (b, a) };
                if uses[value] == 1 && facts[other] == zero {
                    simplify_divisibility(func, facts, inst, cond, value);
                }
            }
            InstructionData::Brif { arg, blocks, .. } if uses[arg] == 1 => {
                let edge = incoming[func.layout.inst_block(inst).expect("branch block")];
                let destination = match func.dfg.value_def(arg) {
                    ValueDef::Result(op, 1)
                        if simplify_overflow(func, facts, &uses, op, inst, edge) =>
                    {
                        blocks[1]
                    }
                    ValueDef::Result(test, 0) if in_range(&func.dfg, facts, test) => blocks[0],
                    _ => continue,
                };
                // Preserve all arguments to the proven edge. The condition
                // has no other use, even for two edges to the same block.
                func.dfg.insts[inst] = InstructionData::Jump {
                    opcode: Opcode::Jump,
                    destination,
                };
            }
            _ => {}
        }
    }
}

// For odd d, multiplication by its inverse permutes all words. Exactly
// the multiples of d map to 0..=MAX/d, where multiplying back cannot
// wrap. Signed inputs must already have passed the unsigned proof.
fn simplify_divisibility(func: &mut Function, facts: &Facts, cmp: Inst, cond: IntCC, value: Value) {
    let ValueDef::Result(rem, 0) = func.dfg.value_def(value) else {
        return;
    };
    let InstructionData::Binary {
        opcode: Opcode::Urem,
        args: [x, d],
    } = func.dfg.insts[rem]
    else {
        return;
    };
    let ty = func.dfg.value_type(x);
    let divisor = facts[d];
    // A newly forwarded alias does not own the counted single use.
    if !matches!(ty, I32 | I64)
        || func.dfg.first_result(rem) != value
        || divisor.lo != divisor.hi
        || divisor.lo <= 1
        || divisor.lo & 1 == 0
    {
        return;
    }
    let d = divisor.lo as u64;
    // d * d = 1 modulo 8. Each step squares the error, so five
    // iterations suffice for the low 64 bits.
    let mut inverse = d;
    for _ in 0..5 {
        inverse = inverse.wrapping_mul(2u64.wrapping_sub(d.wrapping_mul(inverse)));
    }
    let max = u64::MAX >> (64 - ty.bits());
    let mapped = func.replace(rem).imul_imm_u(x, (inverse & max) as i64);
    let predicate = if cond == IntCC::Equal {
        IntCC::UnsignedLessThanOrEqual
    } else {
        IntCC::UnsignedGreaterThan
    };
    func.replace(cmp)
        .icmp_imm_u(predicate, mapped, (max / d) as i64);
}

fn constant_arm(func: &Function, facts: &Facts, edge: BlockCall) -> Option<(Block, i64)> {
    let dfg = &func.dfg;
    let pool = &dfg.value_lists;
    if edge.len(pool) != 0 {
        return None;
    }
    let mut body = func.layout.block_insts(edge.block(pool)).rev();
    let InstructionData::Jump { destination, .. } = dfg.insts[body.next()?] else {
        return None;
    };
    // Skip only a constant and its optional carrier conversion.
    if destination.len(pool) != 1
        || body.enumerate().any(|(n, i)| {
            n >= 2 || !matches!(dfg.insts[i].opcode(), Opcode::Iconst | Opcode::Ireduce)
        })
    {
        return None;
    }
    let value = destination.args(pool).next()?.as_value()?;
    let range = facts[value];
    (dfg.value_type(value) == I32 && range.lo == range.hi)
        .then(|| (destination.block(pool), range.lo))
}

// A dense scalar decision can use one register when all paths supply
// constants to the same join. Keep the original arms for other callers.
fn fold_table(func: &mut Function, facts: &Facts, inst: Inst) -> Option<()> {
    let dfg = &func.dfg;
    let InstructionData::BranchTable { arg, table, .. } = dfg.insts[inst] else {
        return None;
    };
    let entries = &dfg.jump_tables[table];
    let cases = entries.as_slice();
    if !(2..=u64::BITS as usize).contains(&cases.len()) || dfg.value_type(arg) != I32 {
        return None;
    }
    let (join, default) = constant_arm(func, facts, entries.default_block())?;
    let width = u64::BITS / cases.len().next_power_of_two() as u32;
    let mask = (1_i64 << width) - 1;
    let mut packed = 0_u64;
    let (mut min, mut max) = (i64::MAX, i64::MIN);
    for (index, &edge) in cases.iter().enumerate() {
        let (target, value) = constant_arm(func, facts, edge)?;
        if target != join {
            return None;
        }
        min = min.min(value);
        max = max.max(value);
        packed |= ((value & mask) as u64) << (index as u32 * width);
    }
    // With distinct results, no arm can dominate a use after the join.
    // A single shared arm might define another value used there directly.
    if min == max && min == default {
        return None;
    }
    let signed = min < 0;
    if min < -(1_i64 << (width - 1)) || max > (mask >> u32::from(signed)) {
        return None;
    }
    let len = cases.len() as i64;
    let mut c = FuncCursor::new(func);
    c.goto_inst(inst);
    let table = c.ins().iconst(I64, packed as i64);
    let index = c.ins().ishl_imm_u(arg, i64::from(width.ilog2()));
    let bits = c.ins().ushr(table, index);
    let low = c.ins().ireduce(I32, bits);
    let mut value = if width == 32 {
        low
    } else if signed {
        let shift = i64::from(32 - width);
        let upper = c.ins().ishl_imm_u(low, shift);
        c.ins().sshr_imm_u(upper, shift)
    } else {
        c.ins().band_imm_s(low, mask)
    };
    // CLIF masks shift counts. Only a proven bound permits dropping
    // the original default for negative or out-of-range selectors.
    let range = facts[arg];
    if range.lo > range.hi || range.lo < 0 || range.hi >= len {
        let in_range = c.ins().icmp_imm_u(IntCC::UnsignedLessThan, arg, len);
        let fallback = c.ins().iconst(I32, default);
        value = c.ins().select(in_range, value, fallback);
    }
    func.replace(inst).jump(join, &[value.into()]);
    Some(())
}

// Multiplication by -1 flips the sign exactly, including both zeros and
// infinities. Preserve a rounding operation, even for arithmetic NaNs.
// The original product is single-use and becomes dead after substitution.
fn negated(dfg: &DataFlowGraph, facts: &Facts, term: Value) -> Option<Value> {
    let ValueDef::Result(def, 0) = dfg.value_def(term) else {
        return None;
    };
    match dfg.insts[def] {
        InstructionData::Unary {
            opcode: Opcode::Fneg,
            arg,
        } => Some(arg),
        InstructionData::Binary {
            opcode: Opcode::Fmul,
            args: [a, b],
        } => {
            let bits = match dfg.value_type(term) {
                F64 => (-1.0f64).to_bits() as i64,
                F32 => i64::from((-1.0f32).to_bits() as i32),
                _ => return None,
            };
            let minus_one = Interval { lo: bits, hi: bits };
            [(a, b), (b, a)]
                .into_iter()
                .find_map(|(factor, value)| (facts[factor] == minus_one).then_some(value))
        }
        _ => None,
    }
}

// The signed interval order implies unsigned order only within
// the nonnegative half of the carrier. Never truncate a script index.
fn in_range(dfg: &DataFlowGraph, facts: &Facts, test: Inst) -> bool {
    let InstructionData::IntCompare {
        opcode: Opcode::Icmp,
        cond: IntCC::UnsignedLessThan,
        args: [index, length],
    } = dfg.insts[test]
    else {
        return false;
    };
    let (x, y) = (facts[index], facts[length]);
    matches!(dfg.value_type(index), I32 | I64)
        && x != Interval::EMPTY
        && y != Interval::EMPTY
        && x.lo >= 0
        && x.hi < y.lo
}

// Normalize the sole incoming comparison to the arithmetic operand order.
// A merge or either arm of a branch to the same block has no such fact.
fn order(dfg: &DataFlowGraph, edge: Incoming, operands: [Value; 2]) -> Option<IntCC> {
    let Incoming::Brif(branch, taken) = edge else {
        return None;
    };
    let (cond, args) = comparison(dfg, dfg.insts[branch])?;
    let cond = if taken { cond } else { cond.complement() };
    if operands == args {
        Some(cond)
    } else {
        (operands == [args[1], args[0]]).then(|| cond.swap_args())
    }
}

// An in-domain proof deletes the failure edge. Otherwise an operation
// on nonnegative values growing upwards (or negative ones downwards)
// crosses the sign bit exactly on overflow. Zero belongs to the first
// group. Keep both original successors and their arguments.
// For a fixed step only one end of the domain can fail. Compare the
// original input independently of the add or subtract. Widen first so
// subtracting MIN does not require negating it in the source width.
fn overflow_limit(
    op: Opcode,
    [a, b]: [Value; 2],
    [x, y]: [Interval; 2],
    domain: Interval,
) -> Option<(Value, IntCC, i64)> {
    let (base, step) = match op {
        Opcode::Iadd if y.lo == y.hi => (a, i128::from(y.lo)),
        Opcode::Iadd if x.lo == x.hi => (b, i128::from(x.lo)),
        Opcode::Isub if y.lo == y.hi => (a, -i128::from(y.lo)),
        _ => return None,
    };
    let (cc, bound) = if step > 0 {
        (IntCC::SignedGreaterThan, domain.hi)
    } else {
        (IntCC::SignedLessThan, domain.lo)
    };
    Some((base, cc, (i128::from(bound) - step) as i64))
}

fn simplify_overflow(
    func: &mut Function,
    facts: &Facts,
    uses: &SecondaryMap<Value, u8>,
    op: Inst,
    branch: Inst,
    edge: Incoming,
) -> bool {
    let dfg = &mut func.dfg;
    let InstructionData::Binary { opcode, args } = dfg.insts[op] else {
        return false;
    };
    let plain = match opcode {
        Opcode::SaddOverflow => Opcode::Iadd,
        Opcode::SsubOverflow => Opcode::Isub,
        Opcode::SmulOverflow => Opcode::Imul,
        _ => return false,
    };
    let value = dfg.first_result(op);
    let ty = dfg.value_type(value);
    let [x, y] = args.map(|arg| facts[arg]);
    if !matches!(ty, I32 | I64) || x == Interval::EMPTY || y == Interval::EMPTY {
        return false;
    }
    let domain = Interval::full(ty);
    let fits = x.arithmetic(opcode, y, domain).fits;
    if !fits {
        let invert = match plain {
            Opcode::Iadd if x.lo >= 0 && y.lo >= 0 => Some(false),
            Opcode::Iadd if x.hi < 0 && y.hi <= 0 => Some(true),
            Opcode::Isub if x.lo >= 0 && y.hi <= 0 => Some(false),
            Opcode::Isub if x.hi < 0 && y.lo >= 0 => Some(true),
            // A nonnegative difference wraps negative exactly on overflow.
            // A strictly negative difference wraps nonnegative. The signed
            // <= case includes zero and cannot use that second argument.
            Opcode::Isub => match order(dfg, edge, args) {
                Some(IntCC::SignedGreaterThan | IntCC::SignedGreaterThanOrEqual) => Some(false),
                Some(IntCC::SignedLessThan) => Some(true),
                _ => None,
            },
            _ => None,
        };
        let mut cursor = FuncCursor::new(func);
        cursor.goto_inst(branch);
        let test = if invert.is_some() {
            cursor.ins().band_imm_u(value, 1i64 << (ty.bits() - 1))
        } else if let Some((base, cc, limit)) = overflow_limit(plain, args, [x, y], domain)
            // Repeated inputs can keep a second comparison live across calls.
            && uses[base] == 1
        {
            cursor.ins().icmp_imm_s(cc, base, limit)
        } else {
            return false;
        };
        let InstructionData::Brif { arg, blocks, .. } = &mut func.dfg.insts[branch] else {
            unreachable!()
        };
        *arg = test;
        if invert == Some(true) {
            blocks.swap(0, 1);
        }
    }
    let dfg = &mut func.dfg;
    dfg.insts[op] = InstructionData::Binary {
        opcode: plain,
        args,
    };
    dfg.make_inst_results_reusing(op, ty, [Some(value)].into_iter());
    fits
}

/// Order forward loop continuations before ordinary exits. E-graph
/// simplification can discard unused comparisons before lowering.
pub(super) fn order_exits(context: &mut Context) {
    context.compute_loop_analysis();
    let loops = &context.loop_analysis;
    let func = &mut context.func;
    let mut changed = false;
    for &block in context.domtree.cfg_rpo() {
        let Some(inst) = func.layout.last_inst(block) else {
            continue;
        };
        let InstructionData::Brif { blocks, .. } = func.dfg.insts[inst] else {
            continue;
        };
        let targets = blocks.map(|edge| edge.block(&func.dfg.value_lists));
        // Reverse postorder favors the second arm. Leave back edges
        // and cold blocks to Cranelift's existing layout rules.
        if let Some(lp) = loops.innermost_loop(block)
            && loops.is_in_loop(targets[0], lp)
            && !loops.is_in_loop(targets[1], lp)
            && !context.domtree.block_dominates(targets[0], block)
            && !targets.iter().any(|&b| func.layout.is_cold(b))
            && let Some((cc, [lhs, rhs])) = comparison(&func.dfg, func.dfg.insts[inst])
        {
            // The original comparison may still feed another branch.
            let mut cursor = FuncCursor::new(func);
            cursor.goto_inst(inst);
            let inverted = cursor.ins().icmp(cc.complement(), lhs, rhs);
            func.dfg.insts[inst] = InstructionData::Brif {
                opcode: Opcode::Brif,
                arg: inverted,
                blocks: [blocks[1], blocks[0]],
            };
            changed = true;
        }
    }
    if changed {
        context.flowgraph();
    }
}

/// Remember the last single-entry successor on each arm of a condition.
/// RPO visits dominators first. An unrelated test can replace a useful
/// fact, but cannot authorize a fold without dominance at the new use.
pub(super) fn fold_proven_edges(context: &mut Context) {
    let func = &mut context.func;
    let mut known = SecondaryMap::<Value, [Option<Block>; 2]>::with_capacity(func.dfg.num_values());
    let mut changed = false;
    for &block in context.domtree.cfg_rpo() {
        let Some(inst) = func.layout.last_inst(block) else {
            continue;
        };
        let InstructionData::Brif {
            mut arg,
            mut blocks,
            ..
        } = func.dfg.insts[inst]
        else {
            continue;
        };
        // A word and a comparison against zero test the same fact.
        // Normalize a local copy of both outcomes, including arguments.
        if let Some((cc @ (IntCC::Equal | IntCC::NotEqual), [x, y])) =
            comparison(&func.dfg, func.dfg.insts[inst])
            && let ValueDef::Result(zero, 0) = func.dfg.value_def(y)
            && let InstructionData::UnaryImm {
                opcode: Opcode::Iconst,
                imm,
            } = func.dfg.insts[zero]
            && imm.bits() == 0
        {
            arg = x;
            if cc == IntCC::Equal {
                blocks.swap(0, 1);
            }
        }
        let arms = &mut known[arg];
        if let Some(index) = arms.iter().position(|edge| {
            edge.is_some_and(|target| context.domtree.block_dominates(target, block))
        }) {
            // Keep the original BlockCall, including its arguments. Removing
            // edges can only strengthen the original graph's dominance facts.
            func.dfg.insts[inst] = InstructionData::Jump {
                opcode: Opcode::Jump,
                destination: blocks[index],
            };
            changed = true;
            continue;
        }
        // Cranelift counts predecessor instructions. Both arms of the
        // same instruction can supply different values to the same block.
        let targets = blocks.map(|edge| edge.block(&func.dfg.value_lists));
        if targets[0] != targets[1] {
            for (arm, target) in arms.iter_mut().zip(targets) {
                if context.domtree.idom(target) == Some(block)
                    && context.cfg.pred_iter(target).nth(1).is_none()
                {
                    *arm = Some(target);
                }
            }
        }
    }
    if changed {
        context.flowgraph();
    }
}
