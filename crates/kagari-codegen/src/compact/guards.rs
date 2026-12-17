//! Transfer branch facts across all inputs of a checked SSA block.
mod countdown;
#[cfg(test)]
mod tests;

use self::countdown::Steps;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    jit::{
        ArrayBounds, EnumOp, InstalledOp, Intrinsic, JitBody, JitInstruction, JitSlot,
        NativeEffect, ScalarCondition, ScalarOperand, ScalarTerminator, TagStorage,
    },
    numeric_exec::payload::{
        comparison::{Comparison, ComparisonDomain},
        operation::ScalarOperation,
    },
    operations::LoopPredicate,
};
use kagari_types::{
    arithmetic::{IntegerBinaryOp, OverflowPolicy},
    scalar::IntegerType,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    mem,
};

/// Proven operations in a single checked graph. A length supplied by
/// an installed intrinsic is valid only for the current image.
#[derive(Default)]
pub struct Guards(BTreeMap<usize, Proof>);

#[derive(Clone, Copy, Eq, PartialEq)]
enum Proof {
    InRange,
    Fits,
    Selected,
    Branch(VariantBranch),
}

/// Branch immediately consuming the returned variant. Both successors
/// start with an empty outgoing window.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct VariantBranch {
    pub tag: u16,
    /// SSA definition of the boolean test in the caller.
    pub condition: u32,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Limit {
    Constant(u64),
    Length(u32),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Fact {
    Below(Limit),
    /// Both signed operands are nonnegative on this edge.
    IndexBelow(u32),
    Positive,
    // next < limit after a positive step. The lower bound is conditional
    // until next feeds the exact parameter that was stepped.
    Advance {
        previous: u32,
        limit: u32,
    },
    Scalar(u16),
    Direct,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Guard {
    subject: u32,
    fact: Fact,
}

// Bound the number of facts propagated across each edge independently of
// nesting depth. A dropped fact leaves the consumer's original check.
const GUARDS_PER_BLOCK: usize = 8;

#[derive(Clone, Default)]
struct Incoming {
    edges: usize,
    guards: Vec<(Guard, BTreeSet<(usize, usize)>)>,
}

impl Incoming {
    // The same fact may arrive both from an enclosing branch and from
    // the edge's own predicate. Count each arm only once after renaming.
    fn admit(&mut self, guard: Guard, from: usize, arm: usize) -> bool {
        if let Some((_, seen)) = self.guards.iter_mut().find(|(g, _)| *g == guard) {
            return self.edges > 1 && seen.insert((from, arm)) && seen.len() == self.edges;
        }
        if self.guards.len() == GUARDS_PER_BLOCK {
            return false;
        }
        // Most blocks have one incoming edge and a single relevant fact.
        // No edge set needs to allocate in that case.
        let mut seen = BTreeSet::new();
        if self.edges > 1 {
            seen.insert((from, arm));
        }
        if self.guards.is_empty() {
            self.guards.reserve_exact(1);
        }
        self.guards.push((guard, seen));
        self.edges == 1
    }
}

// Scalar and root definitions share one SSA namespace. Record only
// definitions consumed by an edge or a guarded operation.
enum Definition<'a> {
    Limit(Limit),
    Copy(u32),
    Widened(u32),
    Add(ScalarOperand, ScalarOperand),
    Count(u32),
    Test(&'a JitInstruction),
}

type Definitions<'a> = BTreeMap<u32, Definition<'a>>;

// Scalar SSA copies have one dominating source. A block parameter
// terminates the chain even when all its inputs happen to agree. Flatten
// after collection so block order and copy depth do not affect the proof.
fn flatten_copies(
    defs: &mut Definitions,
    copies: Vec<u32>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for mut id in copies {
        let mut root = id;
        while let Some(Definition::Copy(next)) = defs.get(&root) {
            cancel.check()?;
            root = *next;
        }
        while let Some(Definition::Copy(next)) = defs.get_mut(&id) {
            cancel.check()?;
            id = mem::replace(next, root);
        }
    }
    Ok(())
}

fn original(id: u32, defs: &Definitions) -> u32 {
    match defs.get(&id) {
        Some(Definition::Copy(src)) => *src,
        _ => id,
    }
}

impl Guards {
    /// Whether the original array access at this word needs no bounds branch.
    pub fn in_range(&self, pc: usize) -> bool {
        self.0.get(&pc) == Some(&Proof::InRange)
    }

    /// The exact arithmetic at this word fits its declared domain.
    pub fn fits(&self, pc: usize) -> bool {
        self.0.get(&pc) == Some(&Proof::Fits)
    }

    /// Every incoming edge selected this exact enum payload.
    pub fn selected(&self, pc: usize) -> bool {
        self.0.get(&pc) == Some(&Proof::Selected)
    }

    /// A call followed only by a test of its own immediate result and a
    /// branch on that test. The yes and no edges need no staged arguments.
    pub fn variant_branch(&self, pc: usize) -> Option<VariantBranch> {
        match self.0.get(&pc)? {
            Proof::Branch(branch) => Some(*branch),
            _ => None,
        }
    }

    /// Original site of a possible Runtime transfer after installation
    /// and guard analysis. Staging and binding have no transfer of their own.
    pub fn transfer_pc(&self, op: &JitInstruction) -> Option<u32> {
        if self.effect(op) != NativeEffect::Runtime {
            return None;
        }
        Some(match op {
            JitInstruction::Direct(site) => site.pc as u32,
            JitInstruction::Dispatch(group) => group.call.pc,
            JitInstruction::Call(site) => site.pc,
            JitInstruction::Inline(site) => site.pc,
            JitInstruction::Allocate(plan) => plan.site.pc,
            JitInstruction::Construct(site) => site.pc,
            JitInstruction::Effect { pc, .. } => *pc,
            JitInstruction::Field { pc, .. }
            | JitInstruction::Array { pc, .. }
            | JitInstruction::Enum { pc, .. }
            | JitInstruction::Equal { pc, .. }
            | JitInstruction::Literal { pc, .. }
            | JitInstruction::StaticRoot { pc, .. }
            | JitInstruction::Primitive { pc, .. }
            | JitInstruction::ArrayRepeat { pc, .. }
            | JitInstruction::Concat { pc, .. }
            | JitInstruction::Numeric { pc, .. } => *pc as u32,
            JitInstruction::StageRoot { .. }
            | JitInstruction::BindArrayLength { .. }
            | JitInstruction::Copy { .. }
            | JitInstruction::CopyRoot { .. }
            | JitInstruction::ClearRoot { .. }
            | JitInstruction::Constant { .. }
            | JitInstruction::Hash { .. } => return None,
        })
    }

    /// Effect at an original operation after applying its checked guards.
    pub fn effect(&self, op: &JitInstruction) -> NativeEffect {
        if let JitInstruction::Enum {
            pc,
            operation:
                EnumOp::Scalar { .. }
                | EnumOp::Direct { .. }
                | EnumOp::Nested { .. }
                | EnumOp::PairPayload { .. }
                | EnumOp::GroupRoot { .. },
            ..
        } = op
            && self.selected(*pc)
        {
            return NativeEffect::Local;
        }
        op.effect()
    }

    /// Join branch predicates after simultaneous edge renaming.
    /// A missing predecessor proof leaves the original checked access.
    pub fn derive(body: &JitBody, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let mut proven = Self::default();
        let mut checked_add = false;
        let mut comparison = false;
        for block in &body.blocks {
            cancel.check()?;
            for op in &block.instructions {
                cancel.check()?;
                match op {
                    JitInstruction::Numeric { pc, fits: true, .. } => {
                        proven.0.insert(*pc, Proof::Fits);
                    }
                    JitInstruction::Primitive { kind, .. } if kind.indexed() => {
                        return Self::solve(body, cancel);
                    }
                    JitInstruction::Array { .. }
                    | JitInstruction::Enum {
                        operation:
                            EnumOp::Scalar { .. }
                            | EnumOp::Direct { .. }
                            | EnumOp::Nested { .. }
                            | EnumOp::PairPayload { .. }
                            | EnumOp::GroupRoot { .. }
                            | EnumOp::Tag {
                                expected: Some(_), ..
                            },
                        ..
                    } => return Self::solve(body, cancel),
                    JitInstruction::Numeric {
                        op:
                            ScalarOperation::Integer {
                                domain: IntegerType::U64,
                                op: IntegerBinaryOp::Add,
                            },
                        ..
                    } if body.overflow == OverflowPolicy::Checked => checked_add = true,
                    JitInstruction::Numeric {
                        op:
                            ScalarOperation::Compare {
                                domain: ComparisonDomain::U64,
                                condition:
                                    Comparison::Lt | Comparison::Gt | Comparison::Le | Comparison::Ge,
                            },
                        ..
                    } => comparison = true,
                    _ => continue,
                }
                if checked_add && comparison {
                    return Self::solve(body, cancel);
                }
            }
        }
        Ok(proven)
    }

    fn solve(body: &JitBody, cancel: &CancellationToken) -> Result<Self, Cancelled> {
        let mut proven = Self::default();
        let mut defs = Definitions::default();
        let mut copies = Vec::new();
        let mut descending = false;
        let mut incoming = vec![Incoming::default(); body.blocks.len()];
        for block in &body.blocks {
            cancel.check()?;
            for to in block.terminator.successors() {
                cancel.check()?;
                incoming[to].edges += 1;
            }
            for op in &block.instructions {
                cancel.check()?;
                if let JitInstruction::Numeric { pc, fits: true, .. } = op {
                    proven.0.insert(*pc, Proof::Fits);
                }
                descending |= matches!(
                    op,
                    JitInstruction::Numeric {
                        op: ScalarOperation::Integer {
                            domain: IntegerType::I32,
                            op: IntegerBinaryOp::Sub
                        },
                        ..
                    }
                );
                if let Some((id, definition)) = Definition::from_op(op, &body.ssa.operands) {
                    if matches!(definition, Definition::Copy(_)) {
                        copies.push(id);
                    }
                    defs.insert(id, definition);
                }
            }
        }

        flatten_copies(&mut defs, copies, cancel)?;

        // Seed direct predicates before propagating more distant facts.
        let mut edges = VecDeque::new();
        let mut positive = VecDeque::new();
        for (from, block) in body.blocks.iter().enumerate() {
            cancel.check()?;
            if let ScalarTerminator::Branch {
                condition: ScalarCondition::Truthy(id),
                yes,
                no,
            } = block.terminator
                && let Some(Definition::Test(test)) = defs.get(&id)
                && let Some((arm, guard)) = Guard::branch(test, &defs)
            {
                if let Fact::Scalar(tag) = guard.fact
                    && let [
                        ..,
                        JitInstruction::Direct(site),
                        JitInstruction::Enum { dst, .. },
                    ] = block.instructions.as_slice()
                    && *dst == id
                    && site.result == JitSlot::Root(guard.subject)
                    && body.blocks[yes].staged_entry == 0
                    && body.blocks[no].staged_entry == 0
                {
                    proven
                        .0
                        .insert(site.pc, Proof::Branch(VariantBranch { tag, condition: id }));
                }
                edges.push_back((from, arm, [yes, no][arm], guard));
                // Only a closed binary domain proves the complementary
                // ordinal. Keep the edge identity even at a shared target.
                if let JitInstruction::Enum {
                    operation:
                        EnumOp::PairTag {
                            binary: true,
                            expected: Some(tag @ (0 | 1)),
                            ..
                        },
                    ..
                } = **test
                {
                    edges.push_back((
                        from,
                        1,
                        no,
                        Guard {
                            fact: Fact::Scalar(tag ^ 1),
                            ..guard
                        },
                    ));
                }
            } else if let Some((to, guard)) =
                Guard::counted_edge(&block.terminator, body.overflow, &defs)
            {
                edges.push_back((from, 0, to, guard));
                // A nonnegative seed below the limit also proves the
                // limit positive. It can flow into a different column.
                if descending && let Fact::IndexBelow(limit) = guard.fact {
                    positive.push_back((
                        from,
                        0,
                        to,
                        Guard {
                            subject: original(limit, &defs),
                            fact: Fact::Positive,
                        },
                    ));
                }
            }
        }

        // Entry has an implicit ABI edge. A cycle cannot prove itself.
        let mut steps = descending.then(Steps::default);
        let mut subjects = Vec::new();
        // A new subtraction must not displace an independent guard
        // when a block reaches its propagation budget.
        for mut edges in [edges, positive] {
            while let Some((from, arm, to, guard)) = edges.pop_front() {
                cancel.check()?;
                if to == 0 {
                    continue;
                }
                let block = &body.blocks[to];
                subjects.clear();
                let Some(fact) = guard.rename(body, from, to, &defs, &mut subjects, cancel)? else {
                    continue;
                };
                for &subject in &subjects {
                    let guard = Guard { subject, fact };
                    if !incoming[to].admit(guard, from, arm) {
                        continue;
                    }
                    for op in &block.instructions {
                        cancel.check()?;
                        proven.record(guard, op, &defs, &body.ssa.operands, steps.as_mut());
                    }
                    if matches!(
                        block.terminator,
                        ScalarTerminator::Jump { .. } | ScalarTerminator::Branch { .. }
                    ) {
                        for (arm, target) in block.terminator.successors().enumerate() {
                            edges.push_back((to, arm, target, guard));
                        }
                    }
                }
            }
        }
        if let Some(steps) = steps {
            steps.discharge(body, &defs, &mut proven, cancel)?;
        }
        Ok(proven)
    }

    fn record(
        &mut self,
        guard: Guard,
        op: &JitInstruction,
        defs: &Definitions,
        operands: &[u32],
        steps: Option<&mut Steps>,
    ) {
        match *op {
            JitInstruction::Array { .. } | JitInstruction::Primitive { .. } => {
                if let Some(access) = Access::of(op, operands)
                    && guard.covers(access.receiver, access.index, access.bounds, defs)
                {
                    self.0.insert(access.pc, Proof::InRange);
                }
            }
            JitInstruction::Numeric {
                pc,
                dst,
                lhs,
                rhs: Some(rhs),
                op:
                    ScalarOperation::Integer {
                        domain: IntegerType::I32,
                        op,
                    },
                ..
            } => {
                let unit_step = |src, step| {
                    matches!(src, ScalarOperand::Slot(id) if original(id, defs) == guard.subject)
                        && resolve(step, defs) == Some(Limit::Constant(1))
                };
                match (op, guard.fact) {
                    (IntegerBinaryOp::Add, Fact::IndexBelow(limit))
                        if unit_step(lhs, rhs) || unit_step(rhs, lhs) =>
                    {
                        self.0.insert(pc, Proof::Fits);
                        if let Some(steps) = steps {
                            steps.up.insert(dst, original(limit, defs));
                        }
                    }
                    (IntegerBinaryOp::Sub, Fact::Positive) if unit_step(lhs, rhs) => {
                        self.0.insert(pc, Proof::Fits);
                        if let Some(steps) = steps {
                            steps.down.insert(dst, guard.subject);
                        }
                    }
                    _ => {}
                }
            }
            JitInstruction::Numeric {
                pc,
                op:
                    ScalarOperation::Integer {
                        domain: IntegerType::U64,
                        op: IntegerBinaryOp::Add,
                    },
                lhs,
                rhs: Some(rhs),
                ..
            } if guard.permits_sum(lhs, rhs, defs) => {
                self.0.insert(pc, Proof::Fits);
            }
            JitInstruction::Enum { pc, operation, .. } if guard.selects(operation) => {
                self.0.insert(pc, Proof::Selected);
            }
            _ => {}
        }
    }
}

struct Access {
    pc: usize,
    receiver: u32,
    index: u32,
    bounds: ArrayBounds,
}

impl Access {
    // A staged bank position is not a receiver identity. Only evaluated
    // SSA operands can use the same proof as a fixed array.
    fn of(op: &JitInstruction, operands: &[u32]) -> Option<Self> {
        Some(match *op {
            JitInstruction::Array {
                pc,
                receiver,
                index,
                bounds,
                ..
            } => Self {
                pc,
                receiver,
                index,
                bounds,
            },
            JitInstruction::Primitive { pc, kind, args } if kind.indexed() => Self {
                pc,
                receiver: *args.deferred_roots(operands).first()?,
                index: operands[args.scalars.first as usize],
                bounds: ArrayBounds::Dynamic,
            },
            _ => return None,
        })
    }
}

impl<'a> Definition<'a> {
    fn from_op(op: &'a JitInstruction, operands: &[u32]) -> Option<(u32, Self)> {
        match *op {
            JitInstruction::Copy { dst, src } => Some((dst, Self::Copy(src))),
            JitInstruction::Constant { dst, bits } => {
                Some((dst, Self::Limit(Limit::Constant(bits))))
            }
            JitInstruction::Primitive {
                kind: InstalledOp::Intrinsic(Intrinsic::Length, dst),
                args,
                ..
            } => {
                let &[receiver] = args.deferred_roots(operands) else {
                    return None;
                };
                Some((dst, Self::Limit(Limit::Length(receiver))))
            }
            JitInstruction::Numeric {
                op:
                    ScalarOperation::Integer {
                        domain: IntegerType::I32,
                        op: IntegerBinaryOp::Add,
                    },
                dst,
                lhs,
                rhs: Some(rhs),
                ..
            } => Some((dst, Self::Add(lhs, rhs))),
            JitInstruction::Numeric {
                op:
                    ScalarOperation::IntegerConvert {
                        source: IntegerType::I32,
                        target: IntegerType::U64,
                    },
                dst,
                lhs: ScalarOperand::Slot(src),
                ..
            } => Some((dst, Self::Widened(src))),
            JitInstruction::BindArrayLength {
                root,
                length: ScalarOperand::Slot(count),
            } => Some((root, Self::Count(count))),
            JitInstruction::Numeric {
                op: ScalarOperation::Compare { .. },
                dst,
                ..
            }
            | JitInstruction::Enum {
                operation: EnumOp::Tag { .. } | EnumOp::PairTag { .. },
                dst,
                ..
            } => Some((dst, Self::Test(op))),
            _ => None,
        }
    }
}

fn resolve(value: ScalarOperand, defs: &Definitions) -> Option<Limit> {
    match value {
        ScalarOperand::Immediate(n) => Some(Limit::Constant(u64::try_from(n).ok()?)),
        ScalarOperand::Slot(id) => match defs.get(&original(id, defs))? {
            Definition::Limit(limit) => Some(*limit),
            _ => None,
        },
    }
}

impl Limit {
    fn covers(self, receiver: u32, bounds: ArrayBounds) -> bool {
        match (self, bounds) {
            (_, ArrayBounds::InRange) => false,
            (Self::Length(id), _) => receiver == id,
            (Self::Constant(n), ArrayBounds::Exact(count)) => n <= u64::from(count),
            (Self::Constant(_), ArrayBounds::Dynamic) => false,
        }
    }

    // Only the successful comparison refines this particular index.
    // No recurrence, progress or non-wrapping backedge is assumed.
    fn permits_add(self, step: u64) -> bool {
        let exclusive = match self {
            Self::Constant(n) => n,
            Self::Length(_) => u64::from(u32::MAX),
        };
        exclusive.saturating_sub(1).checked_add(step).is_some()
    }
}

impl Guard {
    fn permits_sum(self, lhs: ScalarOperand, rhs: ScalarOperand, defs: &Definitions) -> bool {
        let Fact::Below(limit) = self.fact else {
            return false;
        };
        let matches =
            |v| matches!(v, ScalarOperand::Slot(id) if original(id, defs) == self.subject);
        let other = if matches(lhs) {
            rhs
        } else if matches(rhs) {
            lhs
        } else {
            return false;
        };
        matches!(resolve(other, defs), Some(Limit::Constant(step)) if limit.permits_add(step))
    }

    fn covers(self, receiver: u32, index: u32, bounds: ArrayBounds, defs: &Definitions) -> bool {
        match self.fact {
            Fact::Below(limit) => {
                self.subject == original(index, defs) && limit.covers(receiver, bounds)
            }
            Fact::IndexBelow(limit) => {
                let Some(Definition::Count(count)) = defs.get(&receiver) else {
                    return false;
                };
                // Either a direct signed index or a widened copy has
                // the same bits after the proven nonnegative edge.
                let index = original(index, defs);
                let source = match defs.get(&index) {
                    Some(Definition::Widened(i)) => original(*i, defs),
                    _ => index,
                };
                source == self.subject
                    && matches!(defs.get(count), Some(Definition::Widened(n)) if *n == limit)
            }
            _ => false,
        }
    }

    // Base edges prove 0 <= i < n. A successful positive checked step
    // preserves the lower bound. In wrapping mode only a unit step follows
    // from i < n <= MAX. The backedge itself proves next < n.
    fn counted_edge(
        term: &ScalarTerminator,
        overflow: OverflowPolicy,
        defs: &Definitions,
    ) -> Option<(usize, Guard)> {
        let permitted = |step| step == 1 || (step > 0 && overflow == OverflowPolicy::Checked);
        let (to, subject, fact) = match *term {
            ScalarTerminator::Branch {
                condition:
                    ScalarCondition::LessI32 {
                        lhs,
                        rhs: ScalarOperand::Slot(limit),
                    },
                yes,
                ..
            } => {
                let fact = match *defs.get(&original(lhs, defs))? {
                    Definition::Limit(Limit::Constant(bits)) => {
                        i32::try_from(bits).ok()?;
                        Fact::IndexBelow(limit)
                    }
                    Definition::Add(a, b) => {
                        let step = |src, delta| {
                            let ScalarOperand::Slot(id) = src else {
                                return None;
                            };
                            let Limit::Constant(n) = resolve(delta, defs)? else {
                                return None;
                            };
                            permitted(i32::try_from(n).ok()?).then_some(original(id, defs))
                        };
                        let previous = step(a, b).or_else(|| step(b, a))?;
                        Fact::Advance { previous, limit }
                    }
                    _ => return None,
                };
                (yes, original(lhs, defs), fact)
            }
            ScalarTerminator::ForLoop {
                predicate: LoopPredicate::Less,
                index,
                next,
                limit,
                step,
                back,
                ..
            } if permitted(step) => (
                back,
                next,
                Fact::Advance {
                    previous: index,
                    limit,
                },
            ),
            _ => return None,
        };
        Some((to, Guard { subject, fact }))
    }

    fn branch(test: &JitInstruction, defs: &Definitions) -> Option<(usize, Self)> {
        let guard = match *test {
            JitInstruction::Numeric {
                op:
                    ScalarOperation::Compare {
                        domain: ComparisonDomain::U64,
                        condition,
                    },
                lhs,
                rhs: Some(rhs),
                ..
            } => {
                // Only the strict edge excludes MAX. This remains true when
                // the bound is a parameter or a sign-extended negative i32.
                let (arm, value, bound) = match condition {
                    Comparison::Lt => (0, lhs, rhs),
                    Comparison::Gt => (0, rhs, lhs),
                    Comparison::Ge => (1, lhs, rhs),
                    Comparison::Le => (1, rhs, lhs),
                    _ => return None,
                };
                let ScalarOperand::Slot(subject) = value else {
                    return None;
                };
                let limit = resolve(bound, defs).unwrap_or(Limit::Constant(u64::MAX));
                return Some((
                    arm,
                    Self {
                        subject: original(subject, defs),
                        fact: Fact::Below(limit),
                    },
                ));
            }
            JitInstruction::Enum {
                operation:
                    EnumOp::PairTag {
                        receiver,
                        expected: Some(tag),
                        ..
                    },
                ..
            } => Self {
                subject: receiver,
                fact: Fact::Scalar(tag),
            },
            JitInstruction::Enum {
                operation:
                    EnumOp::Tag {
                        receiver,
                        storage,
                        expected: Some(tag),
                    },
                ..
            } => {
                let fact = match storage {
                    TagStorage::Immediate => Fact::Scalar(tag),
                    // Only one variant carries the forwarded reference.
                    TagStorage::Direct(payload) if tag == payload => Fact::Direct,
                    _ => return None,
                };
                Self {
                    subject: receiver,
                    fact,
                }
            }
            _ => return None,
        };
        Some((0, guard))
    }

    fn selects(self, op: EnumOp) -> bool {
        match op {
            EnumOp::Scalar { receiver, tag }
            | EnumOp::Nested { receiver, tag, .. }
            | EnumOp::PairPayload { receiver, tag, .. }
            | EnumOp::GroupRoot { receiver, tag, .. } => {
                self.subject == receiver && self.fact == Fact::Scalar(tag)
            }
            EnumOp::Direct { receiver } => self.subject == receiver && self.fact == Fact::Direct,
            _ => false,
        }
    }

    fn rename(
        self,
        body: &JitBody,
        from: usize,
        to: usize,
        defs: &Definitions,
        subjects: &mut Vec<u32>,
        cancel: &CancellationToken,
    ) -> Result<Option<Fact>, Cancelled> {
        let Some(join) = body.blocks[to].parameters.get(&body.ssa.joins) else {
            subjects.push(self.subject);
            return Ok(Some(self.fact));
        };
        let Some(inputs) = join.inputs(from as u32) else {
            return Ok(None);
        };
        if let Fact::Advance { previous, limit } = self.fact {
            // A separate latch may carry the conditional step to its
            // header. Never apply it to a sibling column or a new limit.
            let mut returned = false;
            for (param, value) in inputs {
                cancel.check()?;
                if param == limit || param == self.subject {
                    return Ok(None);
                }
                if param == previous {
                    if original(value, defs) != original(self.subject, defs) {
                        return Ok(None);
                    }
                    returned = true;
                }
            }
            if returned {
                subjects.push(previous);
                return Ok(Some(Fact::IndexBelow(limit)));
            }
            subjects.push(self.subject);
            return Ok(Some(self.fact));
        }
        // Passing an index to another parameter does not consume its
        // original proof. Invalidate both on a conflicting redefinition.
        let preserve_index = matches!(self.fact, Fact::Below(_) | Fact::Positive);
        if preserve_index {
            subjects.push(self.subject);
        }
        let mut fact = self.fact;
        for (param, value) in inputs {
            cancel.check()?;
            // A loop can overwrite the very parameter tested last time.
            // Compare against both original IDs, never a partially renamed pair.
            if self.fact == Fact::IndexBelow(param) {
                return Ok(None);
            }
            if self.fact == Fact::Below(Limit::Length(value)) {
                fact = Fact::Below(Limit::Length(param));
            } else if value == self.subject
                || matches!(
                    self.fact,
                    Fact::Below(_) | Fact::IndexBelow(_) | Fact::Positive
                ) && original(value, defs) == self.subject
            {
                // Two columns may copy the same guarded seed but advance
                // independently. Each must meet its own backedge proofs.
                if !preserve_index || param != self.subject {
                    subjects.push(param);
                }
            } else if self.fact == Fact::Below(Limit::Length(param)) || param == self.subject {
                return Ok(None);
            }
        }
        if subjects.is_empty() {
            subjects.push(self.subject);
        }
        Ok(Some(fact))
    }
}
