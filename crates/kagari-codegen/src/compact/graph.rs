//! Compilation-local SSA. A transaction owns all instruction, CFG, operand
//! and join edits. No mutable view escapes into the projection or a backend.
mod check;
mod flow;
mod values;

use self::{flow::Dominance, values::Values};
use super::check_cancel;
use crate::diagnostic::{BackendCompileError, BackendDiagnostic, BackendDiagnosticKind};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{JitBlock, JitBody, JitInstruction, JumpKind, PollSite, ScalarTerminator},
};
use std::{collections::BTreeMap, mem::size_of};

/// Limits are per candidate. Optional work never borrows another body's quota.
#[derive(Clone, Copy, Debug)]
pub struct OptConfig {
    pub growth: usize,
    pub inline_depth: usize,
    pub analysis_steps: usize,
    pub temporary_bytes: usize,
}

impl Default for OptConfig {
    fn default() -> Self {
        Self {
            growth: 256,
            inline_depth: 3,
            analysis_steps: 2_000_000,
            temporary_bytes: 64 << 20,
        }
    }
}

/// Polls precede a script transfer or live on one specific taken edge.
/// Runtime calls perform their own check. A bypass must emit the same poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Poll {
    Call(usize),
    Jump(usize),
    Taken(usize),
}

impl Poll {
    pub fn before(op: &JitInstruction) -> Option<Self> {
        Some(Self::Call(match op {
            JitInstruction::Call(call) => call.pc as usize,
            JitInstruction::Direct(call) => call.pc,
            JitInstruction::Dispatch(group) => group.call.pc as usize,
            JitInstruction::Inline(call) => call.pc as usize,
            _ => return None,
        }))
    }

    pub fn edge(term: &ScalarTerminator) -> Option<Self> {
        match *term {
            ScalarTerminator::Jump {
                kind: JumpKind::BackEdge(pc),
                ..
            } => Some(Self::Jump(pc)),
            ScalarTerminator::ForLoop { pc, .. } => Some(Self::Taken(pc as usize)),
            _ => None,
        }
    }

    /// Filtering happens after graph construction, independently of observation.
    pub fn enabled(self) -> Option<PollSite> {
        EXECUTION_CANCELLATION.then_some(match self {
            Self::Call(pc) | Self::Jump(pc) => PollSite::Instruction(pc),
            Self::Taken(pc) => PollSite::ForLoopBackEdge(pc),
        })
    }
}

/// Word origins of projected operations. Pure moves and staged definitions
/// have no independent fault or recovery PC.
pub fn origin(op: &JitInstruction) -> Option<usize> {
    Some(match op {
        JitInstruction::Direct(site) => site.pc,
        JitInstruction::Dispatch(group) => group.call.pc as usize,
        JitInstruction::Call(site) => site.pc as usize,
        JitInstruction::Inline(site) => site.pc as usize,
        JitInstruction::Allocate(plan) => plan.site.pc as usize,
        JitInstruction::Construct(site) => site.pc as usize,
        JitInstruction::Effect { pc, .. } => *pc as usize,
        JitInstruction::Field { pc, .. }
        | JitInstruction::Array { pc, .. }
        | JitInstruction::Enum { pc, .. }
        | JitInstruction::Equal { pc, .. }
        | JitInstruction::Literal { pc, .. }
        | JitInstruction::StaticRoot { pc, .. }
        | JitInstruction::Primitive { pc, .. }
        | JitInstruction::ArrayRepeat { pc, .. }
        | JitInstruction::Concat { pc, .. }
        | JitInstruction::Numeric { pc, .. } => *pc,
        JitInstruction::StageRoot { .. }
        | JitInstruction::BindArrayLength { .. }
        | JitInstruction::Copy { .. }
        | JitInstruction::CopyRoot { .. }
        | JitInstruction::ClearRoot { .. }
        | JitInstruction::Constant { .. }
        | JitInstruction::Hash { .. } => return None,
    })
}

/// A call is keyed by its original word. A latch is keyed by its
/// working block so two different taken edges cannot share a poll.
#[derive(Default, Clone)]
pub struct Polls {
    calls: BTreeMap<usize, Poll>,
    edges: BTreeMap<usize, Poll>,
}

impl Polls {
    pub fn collect(body: &JitBody) -> Self {
        let mut polls = Self::default();
        for (id, block) in body.blocks.iter().enumerate() {
            for op in &block.instructions {
                if let Some(poll @ Poll::Call(pc)) = Poll::before(op) {
                    polls.calls.insert(pc, poll);
                }
            }
            if let Some(poll) = Poll::edge(&block.terminator) {
                polls.edges.insert(id, poll);
            }
        }
        polls
    }

    pub fn call(&self, pc: usize) -> Option<PollSite> {
        self.calls[&pc].enabled()
    }

    pub fn edge(&self, block: usize) -> Option<PollSite> {
        self.edges.get(&block)?.enabled()
    }

    pub fn active(&self) -> bool {
        EXECUTION_CANCELLATION && !(self.calls.is_empty() && self.edges.is_empty())
    }
}

/// Graph structure and dataflow belong to a single revision of one body.
/// Keys are (block, instruction), with the terminator immediately after
/// the last instruction. Live roots name SSA definitions, never bank slots.
pub struct Analysis {
    pub dominance: Dominance,
    pub polls: Polls,
    pub live_roots: BTreeMap<(usize, usize), Vec<u32>>,
}

struct Budget {
    steps: usize,
    bytes: usize,
    growth: usize,
}

impl Budget {
    fn new(config: OptConfig) -> Self {
        Self {
            steps: config.analysis_steps,
            bytes: config.temporary_bytes,
            growth: config.growth,
        }
    }

    fn spend(&mut self, steps: usize, bytes: usize) -> Result<(), BackendCompileError> {
        self.steps = self.steps.checked_sub(steps).ok_or_else(exhausted)?;
        self.bytes = self.bytes.checked_sub(bytes).ok_or_else(exhausted)?;
        Ok(())
    }
}

fn exhausted() -> BackendCompileError {
    BackendCompileError::unsupported("native SSA work budget exhausted")
}

fn invalid(message: impl Into<String>) -> BackendCompileError {
    BackendCompileError {
        diagnostics: vec![BackendDiagnostic {
            kind: BackendDiagnosticKind::InvalidInput,
            message: message.into(),
        }],
    }
}

fn footprint(body: &JitBody) -> (usize, usize) {
    let mut units = body.blocks.len() + body.ssa.homes.len() + body.ssa.operands.len();
    let mut bytes = body.blocks.len() * size_of::<JitBlock>()
        + body.ssa.homes.len() * 32
        + body.ssa.operands.len() * 4;
    for block in &body.blocks {
        units += block.instructions.len() + block.terminator.successors().count();
        bytes += block.instructions.len() * (size_of::<JitInstruction>() + 64);
    }
    for join in &body.ssa.joins {
        units += join.input_count();
        bytes += (join.input_count() + join.predecessors().len() + join.columns().len()) * 4;
    }
    (units, bytes)
}

/// The original map remains attached to the immutable input for recovery.
/// Working bodies retain their wire indices even for sparse tiered images.
pub struct Graph<'a> {
    input: &'a [Option<JitBody>],
    bodies: Vec<Option<JitBody>>,
    facts: Vec<Option<Analysis>>,
    budgets: Vec<Budget>,
    config: OptConfig,
}

impl<'a> Graph<'a> {
    pub fn new(
        input: &'a [Option<JitBody>],
        config: OptConfig,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let mut graph = Self {
            input,
            bodies: Vec::with_capacity(input.len()),
            facts: Vec::with_capacity(input.len()),
            budgets: Vec::with_capacity(input.len()),
            config,
        };
        for (index, source) in input.iter().enumerate() {
            check_cancel(cancel)?;
            let mut budget = Budget::new(config);
            let analysis = if let Some(body) = source {
                let (work, bytes) = footprint(body);
                let result = budget
                    .spend(work, bytes)
                    .and_then(|()| Analysis::derive(body, input, index, &mut budget, cancel));
                match result {
                    Ok(facts) => Some(facts),
                    Err(error) if error.is_unsupported() => None,
                    Err(error) => return Err(error),
                }
            } else {
                None
            };
            graph
                .bodies
                .push(analysis.as_ref().and(source.as_ref()).cloned());
            graph.facts.push(analysis);
            graph.budgets.push(budget);
        }
        Ok(graph)
    }

    /// Required offline images must reject a declined candidate before
    /// emitting anything. Optional JIT batches retain sparse wire indices.
    pub fn require_all(&self) -> Result<(), BackendCompileError> {
        if self
            .input
            .iter()
            .zip(&self.bodies)
            .any(|(source, working)| source.is_some() && working.is_none())
        {
            return Err(exhausted());
        }
        Ok(())
    }

    pub fn bodies(&self) -> &[Option<JitBody>] {
        &self.bodies
    }

    pub fn analysis(&self, index: usize) -> Option<&Analysis> {
        self.facts.get(index)?.as_ref()
    }

    /// Apply a bounded edit against a complete snapshot. Reject invalid edits
    /// without publishing any part of the candidate. Passes must reserve
    /// analysis steps and temporary storage before constructing new nodes.
    pub fn edit(
        &mut self,
        index: usize,
        cost: EditCost,
        cancel: &CancellationToken,
        apply: impl FnOnce(&mut JitBody, &Analysis),
    ) -> Result<bool, BackendCompileError> {
        check_cancel(cancel)?;
        let Some(body) = self.bodies.get(index).and_then(Option::as_ref) else {
            return Err(invalid("missing SSA edit owner"));
        };
        let budget = &mut self.budgets[index];
        let (old, bytes) = footprint(body);
        if cost.depth > self.config.inline_depth
            || cost.growth > budget.growth
            || budget
                .spend(
                    old.saturating_add(cost.steps),
                    bytes.saturating_add(cost.bytes),
                )
                .is_err()
        {
            return Ok(false);
        }
        let mut candidate = body.clone();
        apply(
            &mut candidate,
            self.facts[index].as_ref().expect("present body"),
        );
        let (new, size) = footprint(&candidate);
        let growth = new.saturating_sub(old);
        if growth > cost.growth || size.saturating_sub(bytes) > cost.bytes {
            return Ok(false);
        }
        let facts = match Analysis::derive(&candidate, self.input, index, budget, cancel) {
            Ok(facts) => facts,
            Err(error) if error.is_unsupported() => return Ok(false),
            Err(error) => return Err(error),
        };
        budget.growth -= growth;
        self.bodies[index] = Some(candidate);
        self.facts[index] = Some(facts);
        Ok(true)
    }
}

#[derive(Clone, Copy, Default)]
pub struct EditCost {
    pub steps: usize,
    pub growth: usize,
    pub bytes: usize,
    pub depth: usize,
}

#[cfg(test)]
mod tests;
