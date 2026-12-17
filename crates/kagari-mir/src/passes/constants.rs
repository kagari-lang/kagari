//! Sparse conditional constant propagation over verified, block-parameter SSA.
//!
//! Facts progress from unknown to constant to varying, and executable edges
//! are never retracted. An edge contributes to the target parameters when first
//! enabled and whenever one of its arguments changes. Rewriting waits for
//! convergence: a loop backedge may invalidate a provisional branch condition.

use crate::{
    function::{BasicBlock, MirFunction, MirModule, MirTemp},
    ids::{LocalId, TempId},
    instruction::{Constant, Instruction, MirValue, Terminator},
    passes::{PassStatistics, Work, compaction, dead::RemovalPlan, scalar::Scalar},
    verify::{MirVerificationError, constant_fits},
};
use kagari_exec::{operations::BinaryOp, slots::SemanticSlots};
use kagari_types::{
    arithmetic::OverflowPolicy,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{collections::VecDeque, mem};

#[cfg(test)]
mod tests;

pub(super) fn simplify(
    module: &mut MirModule,
    statistics: &mut PassStatistics,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    work.charge(0)?;
    let mut removals = RemovalPlan::default();
    for (index, function) in module.functions.iter_mut().enumerate() {
        let facts = Sccp::solve(function, work)?;
        let folded = facts.rewrite(function, statistics, work)?;
        if work.release && folded {
            removals.after_fold(index, function, &facts.executable_blocks, work)?;
        }
    }
    if !removals.is_empty() {
        compaction::apply(&mut module.functions, &removals, work)?;
        statistics.dead_operations_removed += removals.len();
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Fact {
    Unknown,
    Constant(Scalar),
    // Exact typed moves and edges preserve the variant, even when the
    // incoming values carry different payloads. The object is never a literal.
    Variant(usize),
    Varying,
}

impl Fact {
    fn merge(&mut self, incoming: Self) -> bool {
        *self = match (*self, incoming) {
            (_, Self::Unknown) | (Self::Varying, _) => return false,
            (Self::Unknown, incoming) => incoming,
            (Self::Constant(a), Self::Constant(b)) if a.constant() == b.constant() => return false,
            (Self::Variant(a), Self::Variant(b)) if a == b => return false,
            (Self::Constant(_) | Self::Variant(_), _) => Self::Varying,
        };
        true
    }

    fn from_scalar(value: Option<Scalar>) -> Self {
        // Unsupported results and failed checked operations are not constants.
        // In particular, a failure leaves the original trapping instruction intact.
        value.map_or(Self::Varying, Self::Constant)
    }

    fn map(self, evaluate: impl FnOnce(Scalar) -> Option<Scalar>) -> Self {
        match self {
            Self::Constant(value) => Self::from_scalar(evaluate(value)),
            Self::Variant(_) => Self::Varying,
            other => other,
        }
    }

    fn map_pair(self, rhs: Self, evaluate: impl FnOnce(Scalar, Scalar) -> Option<Scalar>) -> Self {
        match (self, rhs) {
            (Self::Varying | Self::Variant(_), _) | (_, Self::Varying | Self::Variant(_)) => {
                Self::Varying
            }
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::Constant(lhs), Self::Constant(rhs)) => Self::from_scalar(evaluate(lhs, rhs)),
        }
    }
}

#[derive(Clone, Copy)]
struct Edge {
    source: usize,
    ordinal: usize,
}

#[derive(Clone, Copy)]
enum User {
    Instruction { block: usize, index: usize },
    Branch(usize),
    Argument { edge: Edge, parameter: TempId },
}

enum Event {
    Block(usize),
    Value(usize),
}

struct Sccp {
    overflow: OverflowPolicy,
    release: bool,
    facts: Vec<Fact>,
    users: Vec<Vec<User>>,
    // A suffix of the same lattice accounts for enum locals. It
    // represents all executable writes, never the last visited store.
    variants: Vec<Option<usize>>,
    executable_blocks: Vec<bool>,
    // Same-target branch arms are different edges and may supply different values.
    executable_edges: Vec<[bool; 2]>,
    pending: VecDeque<Event>,
}

impl Sccp {
    fn solve(function: &MirFunction, work: &mut Work<'_>) -> Result<Self, MirVerificationError> {
        work.charge(function.temps.len().saturating_mul(2))?;
        work.charge(function.blocks.len().saturating_mul(2))?;
        let mut sccp = Self {
            overflow: work.overflow,
            release: work.release,
            facts: vec![Fact::Unknown; function.temps.len()],
            users: vec![Vec::new(); function.temps.len()],
            variants: Vec::new(),
            executable_blocks: vec![false; function.blocks.len()],
            executable_edges: vec![[false; 2]; function.blocks.len()],
            pending: VecDeque::new(),
        };
        if work.release && function.effects.allocates {
            sccp.index_variants(function, work)?;
        }
        sccp.index_users(function, work)?;
        sccp.mark_block(function.entry.index());
        while let Some(event) = sccp.pending.pop_front() {
            work.charge(1)?;
            match event {
                Event::Block(block) => {
                    for index in 0..function.blocks[block].instructions.len() {
                        work.charge(1)?;
                        sccp.visit_instruction(function, block, index);
                    }
                    sccp.visit_terminator(function, block, work)?;
                }
                Event::Value(value) => sccp.visit_users(function, value, work)?,
            }
        }
        Ok(sccp)
    }

    // Promotion needs the dead edges removed by this pass. A match
    // through a local must not keep a wrong-variant payload use live
    // until after promotion. Join immutable tags alone, never payloads,
    // mutable cells or the contents of referenced objects.
    fn index_variants(
        &mut self,
        function: &MirFunction,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        for (&index, ty) in &function.semantic.locals {
            work.charge(1)?;
            if matches!(ty.kind(), TyKind::Enum(_))
                && !function.carriers.locals.contains_key(&index)
            {
                if self.variants.is_empty() {
                    work.charge(function.locals.len())?;
                    self.variants.resize(function.locals.len(), None);
                }
                self.variants[index] = Some(self.facts.len());
                self.facts.push(Fact::Unknown);
                self.users.push(Vec::new());
            }
        }
        for param in &function.params {
            work.charge(1)?;
            if let Some(index) = self.variant(param.local) {
                self.facts[index] = Fact::Varying;
            }
        }
        Ok(())
    }

    fn variant(&self, local: LocalId) -> Option<usize> {
        self.variants.get(local.index()).copied().flatten()
    }

    fn index_users(
        &mut self,
        function: &MirFunction,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        for (block, body) in function.blocks.iter().enumerate() {
            work.charge(1)?;
            for (index, instruction) in body.instructions.iter().enumerate() {
                work.charge(1)?;
                if let Instruction::LoadLocal { local, .. } = instruction
                    && let Some(slot) = self.variant(*local)
                {
                    self.users[slot].push(User::Instruction { block, index });
                } else if matches!(
                    instruction,
                    Instruction::Move { .. }
                        | Instruction::Unary { .. }
                        | Instruction::Binary { .. }
                        | Instruction::Numeric { .. }
                        | Instruction::Convert { .. }
                ) || (self.release
                    && matches!(instruction, Instruction::TestEnumVariant { .. }))
                    || matches!(instruction, Instruction::StoreLocal { local, .. } if self.variant(*local).is_some())
                {
                    for input in instruction.inputs() {
                        work.charge(1)?;
                        self.users[input.temp.index()].push(User::Instruction { block, index });
                    }
                }
            }
            if let Some(terminator) = &body.terminator {
                if let Terminator::Branch { cond, .. } = terminator {
                    work.charge(1)?;
                    self.users[cond.temp.index()].push(User::Branch(block));
                }
                for (ordinal, target) in terminator.successors().into_iter().enumerate() {
                    work.charge(1)?;
                    let edge = Edge {
                        source: block,
                        ordinal,
                    };
                    for (argument, parameter) in body.edge_arguments[ordinal]
                        .iter()
                        .zip(&function.blocks[target.index()].parameters)
                    {
                        work.charge(1)?;
                        self.users[argument.temp.index()].push(User::Argument {
                            edge,
                            parameter: parameter.temp,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    fn mark_block(&mut self, block: usize) {
        if !mem::replace(&mut self.executable_blocks[block], true) {
            self.pending.push_back(Event::Block(block));
        }
    }

    fn mark_edge(
        &mut self,
        function: &MirFunction,
        edge: Edge,
        target: usize,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        work.charge(1)?;
        if mem::replace(&mut self.executable_edges[edge.source][edge.ordinal], true) {
            return Ok(());
        }
        self.mark_block(target);
        for (&argument, &parameter) in function.blocks[edge.source].edge_arguments[edge.ordinal]
            .iter()
            .zip(&function.blocks[target].parameters)
        {
            work.charge(1)?;
            self.update(parameter.temp.index(), self.facts[argument.temp.index()]);
        }
        Ok(())
    }

    fn update(&mut self, value: usize, incoming: Fact) {
        // Each fact changes at most twice, so even without queue deduplication
        // the solver visits each def-use link at most twice after setup.
        if self.facts[value].merge(incoming) && !self.users[value].is_empty() {
            self.pending.push_back(Event::Value(value));
        }
    }

    fn visit_users(
        &mut self,
        function: &MirFunction,
        value: usize,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        for index in 0..self.users[value].len() {
            work.charge(1)?;
            match self.users[value][index] {
                User::Instruction { block, index } if self.executable_blocks[block] => {
                    self.visit_instruction(function, block, index);
                }
                User::Branch(block) if self.executable_blocks[block] => {
                    self.visit_terminator(function, block, work)?;
                }
                User::Argument { edge, parameter }
                    if self.executable_edges[edge.source][edge.ordinal] =>
                {
                    self.update(parameter.index(), self.facts[value]);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn visit_instruction(&mut self, function: &MirFunction, block: usize, index: usize) {
        let instruction = &function.blocks[block].instructions[index];
        if let Instruction::StoreLocal { local, src } = *instruction
            && let Some(slot) = self.variant(local)
        {
            self.update(slot, self.facts[src.temp.index()]);
        } else if let Some(dst) = instruction.output() {
            let output = function.semantic.registers.get(&dst.temp.index());
            let mut incoming = match instruction {
                Instruction::LoadLocal { local, .. } => self
                    .variant(*local)
                    .map_or(Fact::Varying, |slot| self.facts[slot]),
                Instruction::MakeEnum { variant, .. } if self.release => Fact::Variant(*variant),
                Instruction::TestEnumVariant { value, variant, .. } if self.release => {
                    match self.facts[value.temp.index()] {
                        Fact::Unknown => Fact::Unknown,
                        Fact::Variant(actual) => Fact::Constant(Scalar::Bool(actual == *variant)),
                        _ => Fact::Varying,
                    }
                }
                _ => evaluate(instruction, &self.facts, output, self.overflow),
            };
            if let Fact::Constant(value) = incoming
                && !output.is_some_and(|ty| constant_fits(&value.constant(), ty))
            {
                incoming = Fact::Varying;
            }
            self.update(dst.temp.index(), incoming);
        }
    }

    fn visit_terminator(
        &mut self,
        function: &MirFunction,
        block: usize,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        work.charge(1)?;
        let Some(terminator) = &function.blocks[block].terminator else {
            return Ok(());
        };
        let selected = if let Terminator::Branch { cond, .. } = terminator {
            match self.facts[cond.temp.index()] {
                Fact::Unknown => return Ok(()),
                Fact::Constant(Scalar::Bool(condition)) => Some(usize::from(!condition)),
                _ => None,
            }
        } else {
            None
        };
        for (ordinal, target) in terminator.successors().into_iter().enumerate() {
            if selected.is_none_or(|edge| edge == ordinal) {
                self.mark_edge(
                    function,
                    Edge {
                        source: block,
                        ordinal,
                    },
                    target.index(),
                    work,
                )?;
            }
        }
        Ok(())
    }

    fn rewrite(
        &self,
        function: &mut MirFunction,
        statistics: &mut PassStatistics,
        work: &mut Work<'_>,
    ) -> Result<bool, MirVerificationError> {
        let mut folded = false;
        for (index, block) in function.blocks.iter_mut().enumerate() {
            work.charge(1)?;
            // The removal plan checks unreachable blocks for update evidence.
            if !self.executable_blocks[index] {
                continue;
            }
            let mut comparisons = Vec::new();
            for (position, instruction) in block.instructions.iter_mut().enumerate() {
                work.charge(1)?;
                if !matches!(instruction, Instruction::LoadConst { .. })
                    && let Some(dst) = instruction.output()
                    && let Fact::Constant(value) = self.facts[dst.temp.index()]
                {
                    let constant = value.constant();
                    // Recheck the exact destination, including propagated block arguments.
                    if function
                        .semantic
                        .registers
                        .get(&dst.temp.index())
                        .is_some_and(|ty| constant_fits(&constant, ty))
                    {
                        *instruction = Instruction::LoadConst { dst, constant };
                        statistics.constants_folded += 1;
                    }
                }
                if self.release
                    && let Some(comparison) = strict_comparison(
                        instruction,
                        &self.facts,
                        &mut function.semantic,
                        &mut function.temps,
                    )
                {
                    work.charge(3)?;
                    comparisons.push((position, comparison));
                }
            }
            if !comparisons.is_empty() {
                compaction::expand_block(block, comparisons.into_iter(), work)?;
            }
            if let Some(Terminator::Branch { cond, .. }) = &block.terminator
                && let Fact::Constant(Scalar::Bool(condition)) = self.facts[cond.temp.index()]
            {
                select_arm(block, condition);
                folded = true;
                statistics.branches_simplified += 1;
            }
        }
        Ok(folded)
    }
}

// Canonicalize x <= k and k >= x after convergence. Keep all operand
// evaluations and the original bound for other users. The fresh literal and
// comparison both inherit the comparison's source location.
fn strict_comparison(
    instruction: &mut Instruction,
    facts: &[Fact],
    semantic: &mut SemanticSlots,
    temps: &mut Vec<MirTemp>,
) -> Option<Instruction> {
    let Instruction::Binary { dst, op, lhs, rhs } = *instruction else {
        return None;
    };
    let (input, limit) = match op {
        BinaryOp::Le => (lhs, rhs),
        BinaryOp::Ge => (rhs, lhs),
        _ => return None,
    };
    let Fact::Constant(Scalar::I32(k)) = facts[limit.temp.index()] else {
        return None;
    };
    let ty = semantic.registers.get(&limit.temp.index())?;
    if !matches!(ty.kind(), TyKind::Builtin(BuiltinType::I32))
        || temps.len() >= usize::from(u16::MAX)
    {
        return None;
    }
    let constant = Constant::I32(k.checked_add(1)?);
    let bound = MirValue {
        temp: TempId::new(temps.len()),
        ty: limit.ty,
    };
    semantic.registers.insert(bound.temp.index(), ty.clone());
    temps.push(MirTemp { ty: bound.ty });
    *instruction = Instruction::LoadConst {
        dst: bound,
        constant,
    };
    Some(Instruction::Binary {
        dst,
        op: BinaryOp::Lt,
        lhs: input,
        rhs: bound,
    })
}

pub(super) fn select_arm(block: &mut BasicBlock, condition: bool) {
    let Some(Terminator::Branch {
        then_block,
        else_block,
        ..
    }) = block.terminator
    else {
        unreachable!("proved branch");
    };
    let arguments = mem::take(&mut block.edge_arguments[usize::from(!condition)]);
    block.edge_arguments = [arguments, Vec::new()];
    block.terminator = Some(Terminator::Jump(if condition {
        then_block
    } else {
        else_block
    }));
}

fn evaluate(
    instruction: &Instruction,
    facts: &[Fact],
    output: Option<&Ty>,
    overflow: OverflowPolicy,
) -> Fact {
    // Ordinary arithmetic has the same type as its result. A physical I64
    // carrier alone cannot distinguish i64 from u8, u16 or u32.
    let output = match output.map(Ty::kind) {
        Some(TyKind::Builtin(kind)) => Some(*kind),
        _ => None,
    };
    let fact = |value: MirValue| facts[value.temp.index()];
    match instruction {
        Instruction::LoadConst { constant, .. } => {
            Fact::from_scalar(Scalar::from_constant(constant))
        }
        Instruction::Move { src, .. } => fact(*src),
        Instruction::Convert {
            src, conversion, ..
        } => fact(*src).map(|value| value.convert(*conversion, overflow)),
        Instruction::Unary { op, operand, .. } => {
            fact(*operand).map(|value| value.unary(*op, output?, overflow))
        }
        Instruction::Binary { op, lhs, rhs, .. } => fact(*lhs).map_pair(fact(*rhs), |lhs, rhs| {
            lhs.binary(*op, rhs, output?, overflow)
        }),
        Instruction::Numeric {
            operation,
            lhs,
            rhs,
            ..
        } => match rhs {
            Some(rhs) => fact(*lhs).map_pair(fact(*rhs), |lhs, rhs| {
                lhs.numeric(*operation, Some(rhs), overflow)
            }),
            None => fact(*lhs).map(|lhs| lhs.numeric(*operation, None, overflow)),
        },
        _ => Fact::Varying,
    }
}
