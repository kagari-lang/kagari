//! Transfer branch facts across all inputs of a checked SSA block.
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

    /// Effect at an original operation after applying its checked guards.
    pub fn effect(&self, op: &JitInstruction) -> NativeEffect {
        if let JitInstruction::Enum {
            pc,
            operation:
                EnumOp::Scalar { .. }
                | EnumOp::Direct { .. }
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
                    JitInstruction::Array { .. }
                    | JitInstruction::Enum {
                        operation:
                            EnumOp::Scalar { .. }
                            | EnumOp::Direct { .. }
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
            }
        }

        // Entry has an implicit ABI edge. A cycle cannot prove itself.
        let mut subjects = Vec::new();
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
                let mut guard = Guard { subject, fact };
                // A latch can preserve a range only for the very parameter
                // being advanced. A different input may start below zero.
                if let ScalarTerminator::ForLoop { index, .. } = body.blocks[from].terminator
                    && guard.subject != index
                {
                    continue;
                }
                if !incoming[to].admit(guard, from, arm) {
                    continue;
                }
                for op in &block.instructions {
                    cancel.check()?;
                    proven.record(guard, op, &defs);
                    if let JitInstruction::Copy { dst, src } = *op
                        && guard.subject == src
                        && matches!(guard.fact, Fact::IndexBelow(_))
                    {
                        guard.subject = dst;
                    }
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
        Ok(proven)
    }

    fn record(&mut self, guard: Guard, op: &JitInstruction, defs: &Definitions) {
        match *op {
            JitInstruction::Array {
                pc,
                receiver,
                index,
                bounds,
                ..
            } if guard.covers(receiver, index, bounds, defs) => {
                self.0.insert(pc, Proof::InRange);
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
                matches!(defs.get(count), Some(Definition::Widened(n)) if *n == limit)
                    && matches!(defs.get(&index), Some(Definition::Widened(i)) if *i == self.subject)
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
        let (to, subject, limit) = match *term {
            ScalarTerminator::Branch {
                condition:
                    ScalarCondition::LessI32 {
                        lhs,
                        rhs: ScalarOperand::Slot(limit),
                    },
                yes,
                ..
            } => {
                let Some(Definition::Limit(Limit::Constant(bits))) = defs.get(&lhs) else {
                    return None;
                };
                i32::try_from(*bits).ok()?;
                (yes, lhs, limit)
            }
            ScalarTerminator::ForLoop {
                predicate: LoopPredicate::Less,
                next,
                limit,
                step,
                back,
                ..
            } if step == 1 || (step > 0 && overflow == OverflowPolicy::Checked) => {
                (back, next, limit)
            }
            _ => return None,
        };
        Some((
            to,
            Guard {
                subject,
                fact: Fact::IndexBelow(limit),
            },
        ))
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
        // Passing an index to another parameter does not consume its
        // original proof. Invalidate both on a conflicting redefinition.
        let preserve_index = matches!(self.fact, Fact::Below(_));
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
                || preserve_index && original(value, defs) == self.subject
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

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_exec::{
        heap::ArrayKind,
        jit::{BlockParams, CallArgs, JitBlock, JitSlot, Join, JumpKind, NativeSsa, Transfer},
    };

    fn block(instructions: Vec<JitInstruction>, terminator: ScalarTerminator) -> JitBlock {
        JitBlock {
            parameters: BlockParams::default(),
            staged_entry: 0,
            instructions,
            terminator,
        }
    }

    fn fragment(joins: Vec<Join>, blocks: Vec<JitBlock>) -> JitBody {
        JitBody {
            overflow: Default::default(),
            group_result: None,
            export_leaf: None,
            scalar_receiver: false,
            slots: vec![],
            refs: Box::default(),
            param_count: 0,
            ref_count: 0,
            outgoing_refs: 0,
            outgoing_scalars: 0,
            ssa: NativeSsa {
                joins: joins.into_boxed_slice(),
                ..Default::default()
            },
            blocks,
        }
    }

    fn guarded_loop() -> JitBody {
        // SSA fragment. On the first edge i0 < a.len(), on the back
        // edge i1 < b.len(). The header selects both array and index.
        let mut params = BlockParams::default();
        let mut joins = Vec::new();
        params.push(&mut joins, &[0, 2], 8, [0, 1]);
        params.push(&mut joins, &[0, 2], 9, [2, 3]);
        let check = |input, index, dst, yes| {
            let mut args = CallArgs {
                roots: 1,
                deferred: true,
                ..Default::default()
            };
            args.scalars.first = input;
            block(
                vec![
                    JitInstruction::Primitive {
                        pc: dst as usize,
                        kind: InstalledOp::Intrinsic(Intrinsic::Length, dst),
                        args,
                    },
                    JitInstruction::Numeric {
                        fits: false,
                        pc: dst as usize + 1,
                        op: ScalarOperation::Compare {
                            domain: ComparisonDomain::U64,
                            condition: Comparison::Lt,
                        },
                        dst: dst + 1,
                        lhs: ScalarOperand::Slot(index),
                        rhs: Some(ScalarOperand::Slot(dst)),
                    },
                ],
                ScalarTerminator::Branch {
                    condition: ScalarCondition::Truthy(dst + 1),
                    yes,
                    no: 3,
                },
            )
        };
        let access = JitInstruction::Array {
            pc: 10,
            bounds: ArrayBounds::Dynamic,
            receiver: 8,
            index: 9,
            kind: ArrayKind::I32,
            transfer: Transfer::ReadScalar(10),
        };
        let mut header = check(1, 3, 6, 2);
        header.parameters = params;
        header.instructions.insert(0, access);
        let mut body = fragment(
            joins,
            vec![
                check(0, 2, 4, 1),
                header,
                block(
                    vec![],
                    ScalarTerminator::Jump {
                        target: 1,
                        kind: JumpKind::BackEdge(11),
                    },
                ),
                block(
                    vec![],
                    ScalarTerminator::Return {
                        pc: 12,
                        value: JitSlot::Empty,
                    },
                ),
            ],
        );
        body.ssa.operands = Box::new([0, 1]);
        body
    }

    #[test]
    fn a_selected_payload_must_follow_the_tested_value_on_every_edge() {
        let mut body = guarded_loop();
        let cancel = CancellationToken::default();
        let tag = |receiver, dst, storage, expected| JitInstruction::Enum {
            pc: dst as usize,
            dst,
            operation: EnumOp::Tag {
                receiver,
                storage,
                expected: Some(expected),
            },
        };
        let read = |operation| JitInstruction::Enum {
            pc: 10,
            dst: 10,
            operation,
        };
        body.blocks[0].instructions = vec![tag(0, 5, TagStorage::Immediate, 0)];
        body.blocks[1].instructions = vec![
            read(EnumOp::Scalar {
                receiver: 8,
                tag: 0,
            }),
            tag(1, 7, TagStorage::Immediate, 0),
        ];
        let effect = |body: &JitBody| {
            Guards::derive(body, &cancel)
                .unwrap()
                .effect(&body.blocks[1].instructions[0])
        };
        assert_eq!(effect(&body), NativeEffect::Local);
        body.blocks[1].instructions[1] = tag(8, 7, TagStorage::Immediate, 0);
        assert_eq!(effect(&body), NativeEffect::Runtime);
        body.blocks[1].instructions[1] = tag(1, 7, TagStorage::Immediate, 1);
        assert_eq!(effect(&body), NativeEffect::Runtime);

        // Matching an empty variant cannot authorize a reference load.
        let storage = TagStorage::Direct(1);
        body.blocks[1].instructions =
            vec![read(EnumOp::Direct { receiver: 8 }), tag(1, 7, storage, 0)];
        body.blocks[0].instructions[0] = tag(0, 5, storage, 0);
        assert_eq!(effect(&body), NativeEffect::Runtime);
        body.blocks[0].instructions[0] = tag(0, 5, storage, 1);
        body.blocks[1].instructions[1] = tag(1, 7, storage, 1);
        assert_eq!(effect(&body), NativeEffect::Local);

        // A mixed group is guarded by its scalar tag, even though the
        // projected value occupies a separate root home.
        let group = |receiver, dst, tag| JitInstruction::Enum {
            pc: dst as usize,
            dst,
            operation: EnumOp::PairTag {
                binary: true,
                receiver,
                expected: Some(tag),
            },
        };
        body.blocks[0].instructions[0] = group(0, 5, 1);
        body.blocks[1].instructions = vec![
            read(EnumOp::GroupRoot {
                receiver: 8,
                payload: 9,
                tag: 1,
            }),
            group(1, 7, 1),
        ];
        assert_eq!(effect(&body), NativeEffect::Local);
        body.blocks[1].instructions[1] = group(3, 7, 1);
        assert_eq!(effect(&body), NativeEffect::Runtime);

        // Test the opposite tag on the backedge and take its false arm.
        // A third alternative removes the proof at the same join.
        body.blocks[1].instructions[1] = group(1, 7, 0);
        body.blocks[1].terminator = ScalarTerminator::Branch {
            condition: ScalarCondition::Truthy(7),
            yes: 3,
            no: 2,
        };
        assert_eq!(effect(&body), NativeEffect::Local);
        let JitInstruction::Enum {
            operation: EnumOp::PairTag { binary, .. },
            ..
        } = &mut body.blocks[1].instructions[1]
        else {
            unreachable!()
        };
        *binary = false;
        assert_eq!(effect(&body), NativeEffect::Runtime);
    }

    #[test]
    fn every_input_must_check_the_selected_pair() {
        let mut body = guarded_loop();
        let cancel = CancellationToken::default();
        let proven = |body: &JitBody| Guards::derive(body, &cancel).unwrap().in_range(10);
        assert!(proven(&body));

        // Testing the old array on the last edge gives no bound on b.
        body.ssa.operands[1] = 8;
        assert!(!proven(&body));
        body.ssa.operands[1] = 1;
        // Both outcomes now reach the backedge, even when i1 == b.len().
        let ScalarTerminator::Branch { no, .. } = &mut body.blocks[1].terminator else {
            unreachable!()
        };
        *no = 2;
        assert!(!proven(&body));
    }

    #[test]
    fn a_signed_loop_needs_nonnegative_indices_and_the_same_widened_extent() {
        // Allocate from n, start at zero via a copy, compare against n on
        // both edges and access through a separate conversion of the index.
        let mut header = BlockParams::default();
        let mut joins = Vec::new();
        header.push(&mut joins, &[1, 2], 6, [5, 9]);
        let widen = |dst, lhs| JitInstruction::Numeric {
            fits: false,
            pc: dst as usize,
            op: ScalarOperation::IntegerConvert {
                source: IntegerType::I32,
                target: IntegerType::U64,
            },
            dst,
            lhs: ScalarOperand::Slot(lhs),
            rhs: None,
        };
        let entry = block(
            vec![
                JitInstruction::Constant { dst: 2, bits: 0 },
                widen(3, 0),
                JitInstruction::BindArrayLength {
                    root: 4,
                    length: ScalarOperand::Slot(3),
                },
            ],
            ScalarTerminator::Branch {
                condition: ScalarCondition::LessI32 {
                    lhs: 2,
                    rhs: ScalarOperand::Slot(0),
                },
                yes: 1,
                no: 3,
            },
        );
        let init = block(
            vec![JitInstruction::Copy { dst: 5, src: 2 }],
            ScalarTerminator::Jump {
                target: 2,
                kind: JumpKind::Fallthrough,
            },
        );
        let reads = vec![
            widen(7, 6),
            JitInstruction::Array {
                pc: 10,
                bounds: ArrayBounds::Dynamic,
                receiver: 4,
                index: 7,
                kind: ArrayKind::I32,
                transfer: Transfer::ReadScalar(8),
            },
        ];
        let latch = |index, step| ScalarTerminator::ForLoop {
            predicate: LoopPredicate::Less,
            pc: 11,
            index,
            next: 9,
            limit: 0,
            step,
            back: 2,
            exit: 3,
        };
        let mut loop_body = block(reads, latch(6, 1));
        loop_body.parameters = header;
        let exit = block(
            vec![],
            ScalarTerminator::Return {
                pc: 12,
                value: JitSlot::Empty,
            },
        );
        let mut body = fragment(joins, vec![entry, init, loop_body, exit]);
        let proven = |body: &JitBody| {
            Guards::derive(body, &CancellationToken::default())
                .unwrap()
                .in_range(10)
        };
        body.overflow = OverflowPolicy::Wrapping;
        assert!(proven(&body));
        body.blocks[2].terminator = latch(6, 2);
        assert!(!proven(&body));
        body.overflow = OverflowPolicy::Checked;
        assert!(proven(&body));
        body.blocks[2].terminator = latch(6, -1);
        assert!(!proven(&body));
        body.blocks[2].terminator = latch(1, 1);
        assert!(!proven(&body));
        body.blocks[2].terminator = latch(6, 1);
        body.blocks[0].instructions[1] = widen(3, 1);
        assert!(!proven(&body));
        body.blocks[0].instructions[1] = widen(3, 0);
        body.blocks[0].instructions[0] = JitInstruction::Constant {
            dst: 2,
            bits: u64::MAX,
        };
        assert!(!proven(&body));
    }

    fn below_four(src: u32, dst: u32) -> JitInstruction {
        JitInstruction::Numeric {
            fits: false,
            pc: dst as usize,
            op: ScalarOperation::Compare {
                domain: ComparisonDomain::U64,
                condition: Comparison::Lt,
            },
            dst,
            lhs: ScalarOperand::Slot(src),
            rhs: Some(ScalarOperand::Immediate(4)),
        }
    }

    fn increment(src: u32, dst: u32) -> JitInstruction {
        JitInstruction::Numeric {
            fits: false,
            pc: dst as usize,
            op: ScalarOperation::Integer {
                domain: IntegerType::U64,
                op: IntegerBinaryOp::Add,
            },
            dst,
            lhs: ScalarOperand::Slot(src),
            rhs: Some(ScalarOperand::Immediate(1)),
        }
    }

    #[test]
    fn an_unknown_unsigned_limit_excludes_max_only_on_the_strict_edge() {
        // A rotated loop copies the same seed into two columns. Only
        // the first column is checked again at the latch. A negative
        // i32 limit can widen to MAX, so a step of two can still fail.
        let mut params = BlockParams::default();
        let mut joins = Vec::new();
        params.push(&mut joins, &[1, 3], 7, [5, 9]);
        params.push(&mut joins, &[1, 3], 6, [4, 13]);
        let test = |dst, lhs, condition, rhs| JitInstruction::Numeric {
            fits: false,
            pc: dst as usize,
            op: ScalarOperation::Compare {
                domain: ComparisonDomain::U64,
                condition,
            },
            dst,
            lhs: ScalarOperand::Slot(lhs),
            rhs: Some(ScalarOperand::Slot(rhs)),
        };
        let entry = block(
            vec![
                JitInstruction::Constant { dst: 1, bits: 0 },
                JitInstruction::Numeric {
                    fits: false,
                    pc: 2,
                    op: ScalarOperation::IntegerConvert {
                        source: IntegerType::I32,
                        target: IntegerType::U64,
                    },
                    dst: 2,
                    lhs: ScalarOperand::Slot(0),
                    rhs: None,
                },
                test(3, 1, Comparison::Lt, 2),
            ],
            ScalarTerminator::Branch {
                condition: ScalarCondition::Truthy(3),
                yes: 1,
                no: 4,
            },
        );
        // Unrelated copies must not compete for guard slots.
        let mut copies = vec![JitInstruction::Copy { dst: 4, src: 1 }];
        copies.extend((0..GUARDS_PER_BLOCK as u32).map(|i| JitInstruction::Copy {
            dst: 14 + i,
            src: 1,
        }));
        copies.push(JitInstruction::Copy { dst: 5, src: 4 });
        let init = block(
            copies,
            ScalarTerminator::Jump {
                target: 2,
                kind: JumpKind::Fallthrough,
            },
        );
        let mut header = block(
            vec![
                increment(6, 8),
                increment(7, 9),
                test(10, 2, Comparison::Le, 9),
            ],
            ScalarTerminator::Branch {
                condition: ScalarCondition::Truthy(10),
                yes: 4,
                no: 3,
            },
        );
        header.parameters = params;
        let latch = block(
            vec![],
            ScalarTerminator::Jump {
                target: 2,
                kind: JumpKind::BackEdge(11),
            },
        );
        let exit = block(
            vec![],
            ScalarTerminator::Return {
                pc: 12,
                value: JitSlot::Empty,
            },
        );
        let mut body = fragment(joins, vec![entry, init, header, latch, exit]);
        body.overflow = OverflowPolicy::Checked;
        let fits = |body: &JitBody| {
            let guards = Guards::derive(body, &CancellationToken::default()).unwrap();
            [guards.fits(8), guards.fits(9)]
        };
        assert_eq!(fits(&body), [false, true]);
        *body.blocks[1].instructions.last_mut().unwrap() = JitInstruction::Copy { dst: 5, src: 13 };
        assert_eq!(fits(&body), [false, false]);
        *body.blocks[1].instructions.last_mut().unwrap() = JitInstruction::Copy { dst: 5, src: 4 };
        // The false edge of limit < next admits equality.
        body.blocks[2].instructions[2] = test(10, 2, Comparison::Lt, 9);
        assert_eq!(fits(&body), [false, false]);
        body.blocks[2].instructions[2] = test(10, 9, Comparison::Ge, 2);
        let replace_step = |body: &mut JitBody, step| {
            let JitInstruction::Numeric { lhs, rhs, .. } = &mut body.blocks[2].instructions[1]
            else {
                unreachable!()
            };
            *lhs = step;
            *rhs = Some(ScalarOperand::Slot(7));
        };
        replace_step(&mut body, ScalarOperand::Immediate(1));
        assert_eq!(fits(&body), [false, true]);
        replace_step(&mut body, ScalarOperand::Immediate(2));
        assert_eq!(fits(&body), [false, false]);
        replace_step(&mut body, ScalarOperand::Slot(2));
        assert_eq!(fits(&body), [false, false]);
    }

    #[test]
    fn a_repeated_test_on_one_path_cannot_cover_another_predecessor() {
        // Both paths reach block 5. On 1 -> 3 -> 5 the same predicate
        // is tested twice. Only 2 -> 5 can prove the other incoming edge.
        let branch = |id, yes, no| ScalarTerminator::Branch {
            condition: ScalarCondition::Truthy(id),
            yes,
            no,
        };
        let exit = |pc| ScalarTerminator::Return {
            pc,
            value: JitSlot::Empty,
        };
        let mut body = fragment(
            vec![],
            vec![
                block(vec![below_four(0, 3)], branch(1, 1, 2)),
                block(vec![], branch(3, 3, 4)),
                block(vec![], branch(3, 5, 4)),
                block(vec![], branch(3, 5, 4)),
                block(vec![], exit(5)),
                block(vec![increment(0, 6)], exit(7)),
            ],
        );
        let fits = |body: &JitBody| {
            Guards::derive(body, &CancellationToken::default())
                .unwrap()
                .fits(6)
        };
        assert!(fits(&body));
        body.blocks[2].terminator = branch(2, 5, 4);
        assert!(!fits(&body));
    }

    #[test]
    fn a_deep_guard_chain_retains_the_nearest_proof_and_checks_the_rest() {
        let count = GUARDS_PER_BLOCK as u32 + 1;
        let mut blocks: Vec<_> = (0..count)
            .map(|i| {
                block(
                    vec![below_four(i, count + i)],
                    ScalarTerminator::Branch {
                        condition: ScalarCondition::Truthy(count + i),
                        yes: i as usize + 1,
                        no: count as usize + 1,
                    },
                )
            })
            .collect();
        let pc = 2 * count;
        blocks.push(block(
            vec![increment(0, pc), increment(count - 1, pc + 1)],
            ScalarTerminator::Return {
                pc: pc as usize + 2,
                value: JitSlot::Empty,
            },
        ));
        blocks.push(block(
            vec![],
            ScalarTerminator::Return {
                pc: pc as usize + 3,
                value: JitSlot::Empty,
            },
        ));
        let body = fragment(vec![], blocks);
        let guards = Guards::derive(&body, &CancellationToken::default()).unwrap();
        assert!(!guards.fits(pc as usize));
        assert!(guards.fits(pc as usize + 1));
    }

    #[test]
    fn a_literal_limit_bounds_the_access_and_the_step_independently() {
        let mut body = guarded_loop();
        let cancel = CancellationToken::default();
        // Both incoming comparisons use four. Even a very large step
        // can fit, but the array must still contain index three.
        body.blocks[0].instructions[0] = JitInstruction::Constant { dst: 4, bits: 4 };
        let header = &mut body.blocks[1].instructions;
        header[1] = JitInstruction::Constant { dst: 6, bits: 4 };
        let set_extent = |body: &mut JitBody, count| {
            let JitInstruction::Array { bounds, .. } = &mut body.blocks[1].instructions[0] else {
                unreachable!()
            };
            *bounds = ArrayBounds::Exact(count);
        };
        header.extend([
            JitInstruction::Constant {
                dst: 11,
                bits: u64::MAX - 3,
            },
            JitInstruction::Numeric {
                fits: false,
                pc: 13,
                op: ScalarOperation::Integer {
                    domain: IntegerType::U64,
                    op: IntegerBinaryOp::Add,
                },
                dst: 12,
                lhs: ScalarOperand::Slot(9),
                rhs: Some(ScalarOperand::Slot(11)),
            },
        ]);
        set_extent(&mut body, 3);
        let narrow = Guards::derive(&body, &cancel).unwrap();
        assert!(!narrow.in_range(10));
        assert!(narrow.fits(13));

        set_extent(&mut body, 4);
        body.blocks[1].instructions[3] = JitInstruction::Constant {
            dst: 11,
            bits: u64::MAX - 2,
        };
        let wide = Guards::derive(&body, &cancel).unwrap();
        assert!(wide.in_range(10));
        assert!(!wide.fits(13));
    }
}
