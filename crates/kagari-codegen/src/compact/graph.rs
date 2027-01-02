//! Compilation-local SSA. A transaction owns all instruction, CFG, operand
//! and join edits. No mutable view escapes into the projection or a backend.
mod check;
mod escape;
pub(super) mod flow;
mod inline;
mod memory;
pub(super) mod values;

use self::{flow::Dominance, values::Values};
use super::{check_cancel, guards::Guards, invalid};
use crate::diagnostic::BackendCompileError;
use kagari_base::cancellation::CancellationToken;
#[cfg(feature = "jit-call-controls")]
use kagari_exec::jit::timing;
use kagari_exec::{
    abi::{native_call::EXECUTION_CANCELLATION, representation::ValueType},
    jit::{
        JitBlock, JitBody, JitInstruction, JumpKind, PollSite, ProductTransfer, ScalarTerminator,
    },
    layout::TargetLayout,
};
use std::{collections::BTreeMap, mem::size_of, sync::Arc};
#[cfg(feature = "jit-dump")]
use std::{
    env,
    fmt::Debug,
    io::{self, Write},
};

/// Limits are per candidate. Optional work never borrows another body's quota.
#[derive(Clone, Copy, Debug)]
pub struct OptConfig {
    pub target: TargetLayout,
    /// Retain this many independent ranges, selectors and twice as
    /// many difference limits per control-flow edge.
    pub edge_facts: usize,
    /// Shared credit for call expansion and positive graph edits.
    /// Count at least the added instructions and join inputs.
    pub growth: usize,
    pub inline_depth: usize,
    pub analysis_steps: usize,
    pub temporary_bytes: usize,
}

impl Default for OptConfig {
    fn default() -> Self {
        Self {
            target: TargetLayout::HOST,
            edge_facts: 24,
            growth: 256,
            inline_depth: 4,
            analysis_steps: 2_000_000,
            temporary_bytes: 64 << 20,
        }
    }
}

/// Polls precede a script transfer or live on one specific taken edge.
/// Runtime calls perform their own check. A bypass must emit the same poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
            JitInstruction::Poll { pc } | JitInstruction::Primitive { pc, .. } => *pc,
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
            ScalarTerminator::NativeFailure { pc, .. } => Some(Self::Call(pc)),
            _ => None,
        }
    }

    /// Enabled sites in this exact revision. The instruction and taken
    /// edge already carry the origin needed when emitting their check.
    pub fn sites(body: &JitBody) -> impl Iterator<Item = PollSite> {
        body.blocks
            .iter()
            .flat_map(|block| {
                block
                    .instructions
                    .iter()
                    .filter_map(Self::before)
                    .chain(Self::edge(&block.terminator))
            })
            .filter_map(Self::enabled)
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
        JitInstruction::Direct(site) | JitInstruction::Probe { call: site, .. } => site.pc,
        JitInstruction::Dispatch(group) => group.call.pc as usize,
        JitInstruction::Call(site) => site.pc as usize,
        JitInstruction::Poll { pc } => *pc,
        JitInstruction::Allocate(plan) => plan.site.pc as usize,
        JitInstruction::Construct(site) => site.pc as usize,
        JitInstruction::Effect { pc, .. } => *pc as usize,
        JitInstruction::Field { pc, .. }
        | JitInstruction::Array { pc, .. }
        | JitInstruction::ProductArray { pc, .. }
        | JitInstruction::Enum { pc, .. }
        | JitInstruction::Equal { pc, .. }
        | JitInstruction::Literal { pc, .. }
        | JitInstruction::StaticRoot { pc, .. }
        | JitInstruction::Primitive { pc, .. }
        | JitInstruction::ArrayRepeat { pc, .. }
        | JitInstruction::Concat { pc, .. }
        | JitInstruction::Numeric { pc, .. } => *pc,
        JitInstruction::FrameFits { pc, .. } => *pc,
        JitInstruction::ReleaseWindow
        | JitInstruction::StageRoot { .. }
        | JitInstruction::BindArrayLength { .. }
        | JitInstruction::Copy { .. }
        | JitInstruction::CopyRoot { .. }
        | JitInstruction::ClearRoot { .. }
        | JitInstruction::Constant { .. }
        | JitInstruction::Hash { .. } => return None,
    })
}

/// Graph structure and dataflow belong to a single revision of one body.
/// Keys are (block, instruction), with the terminator immediately after
/// the last instruction. Live roots name SSA definitions, never bank slots.
pub struct Analysis {
    pub dominance: Dominance,
    /// Whether the prologue needs the cancellation flag for this revision.
    pub has_polls: bool,
    pub guards: Arc<Guards>,
    pub live_roots: BTreeMap<(usize, usize), Vec<u32>>,
}

/// Final rebindable body and the facts needed by one object worker.
pub struct ObjectInput {
    pub body: JitBody,
    pub has_polls: bool,
    pub guards: Arc<Guards>,
}

pub(super) struct Budget {
    target: TargetLayout,
    pub(super) edge_facts: usize,
    steps: usize,
    bytes: usize,
    growth: usize,
}

impl Budget {
    pub(super) fn new(config: OptConfig) -> Self {
        Self {
            target: config.target,
            edge_facts: config.edge_facts.min(128),
            steps: config.analysis_steps,
            bytes: config.temporary_bytes,
            growth: config.growth,
        }
    }

    pub(super) fn spend(&mut self, steps: usize, bytes: usize) -> Result<(), BackendCompileError> {
        self.steps = self.steps.checked_sub(steps).ok_or_else(exhausted)?;
        self.bytes = self.bytes.checked_sub(bytes).ok_or_else(exhausted)?;
        Ok(())
    }
}

#[cfg(feature = "jit-dump")]
fn remark(input: &[Option<JitBody>], index: usize, stage: &str, reason: impl Debug) {
    if env::var_os("KAGARI_JIT_METRICS").is_some() {
        let _ = writeln!(
            io::stderr().lock(),
            "JIT_DECLINE,body={},stage={stage},reason={reason:?}",
            JitBody::runtime_origin(input, index)
        );
    }
}

fn exhausted() -> BackendCompileError {
    BackendCompileError::unsupported("native SSA work budget exhausted")
}

/// Estimate the owned snapshot, including variable-length operands. Shared
/// declaration types, layout tables and recovery maps are borrowed through Arc.
fn footprint(body: &JitBody) -> (usize, usize) {
    let mut units = body.blocks.len()
        + body.ssa.homes.len()
        + body.ssa.operands.len()
        + body.slots.len()
        + body.refs.len()
        + body.ssa.joins.len()
        + body.ssa.working.scopes.len()
        + body.ssa.working.roots.len();
    let mut bytes = body.blocks.capacity() * size_of::<JitBlock>()
        + body.ssa.homes.len() * 32
        + size_of_val(&*body.ssa.operands)
        + body.slots.capacity() * size_of::<ValueType>()
        + size_of_val(&*body.refs)
        + size_of_val(&*body.ssa.joins)
        + size_of_val(body.ssa.working.scopes.as_slice())
        + size_of_val(body.ssa.working.roots.as_slice());
    if let Some(roots) = &body.ssa.local_roots {
        bytes += size_of_val(&*roots.usage);
    }
    for fragment in &body.ssa.working.fragments {
        units += fragment.blocks.len() + 1;
        bytes += size_of_val(fragment) + size_of_val(fragment.blocks.as_slice());
    }
    for block in &body.blocks {
        units += block.instructions.len() + block.terminator.successors().count();
        bytes += block.instructions.capacity() * size_of::<JitInstruction>()
            + block.instructions.len() * 64;
        for op in &block.instructions {
            bytes += match op {
                JitInstruction::ProductArray {
                    transfer: ProductTransfer::Read(ids) | ProductTransfer::Write(ids),
                    ..
                } => {
                    units += ids.len();
                    size_of_val(&**ids)
                }
                JitInstruction::Allocate(site) => size_of_val(&**site),
                JitInstruction::Direct(call) => size_of_val(&**call),
                JitInstruction::Probe { call, view } => {
                    if let Some((_, site)) = view {
                        units += usize::from(site.args.scalars.count);
                    }
                    size_of_val(&**call)
                }
                JitInstruction::Dispatch(group) => {
                    units += group.arms.len();
                    size_of_val(&**group) + size_of_val(&*group.arms)
                }
                _ => 0,
            };
        }
        match &block.terminator {
            ScalarTerminator::Switch { cases, .. } => {
                bytes += cases.capacity() * size_of::<(u64, usize)>()
            }
            ScalarTerminator::Select(table) => {
                units += table.values.len();
                bytes += size_of_val(&**table) + size_of_val(&*table.values);
            }
            _ => {}
        }
    }
    for join in &body.ssa.joins {
        let len = join.input_count() + join.predecessors().len() + join.columns().len();
        units += len;
        bytes += len * 4;
    }
    (units, bytes)
}

/// Whether a caller is guaranteed to use this installation for its
/// ordinary calls, including a miss that reaches the interpreter.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    Current,
    Rebindable,
}

/// Only expansion may add scopes. A memory edit inherits all existing proofs
/// and can additionally depend on more ordinary implementations.
enum Change {
    PreserveScopes { sources: Box<[usize]> },
    ExpandScopes,
}

/// The analysis belongs to this exact private body, after its last rewrite.
struct Candidate {
    body: JitBody,
    facts: Analysis,
    remaining_growth: usize,
    change: Change,
}

/// The original map remains attached to the immutable input for recovery.
/// Working bodies retain their wire indices even for sparse tiered images.
pub struct Graph<'a> {
    input: &'a [Option<JitBody>],
    bodies: Vec<Option<JitBody>>,
    facts: Vec<Option<Analysis>>,
    memory_assumptions: BTreeMap<usize, Box<[usize]>>,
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
            memory_assumptions: BTreeMap::new(),
            budgets: Vec::with_capacity(input.len()),
            config,
        };
        for (index, source) in input.iter().enumerate() {
            check_cancel(cancel)?;
            let mut budget = Budget::new(config);
            let analysis = if let Some(body) = source {
                {
                    #[cfg(feature = "jit-call-controls")]
                    let _verification = timing::nested("verification");
                    check::projection(body, cancel)?;
                }
                let (work, bytes) = footprint(body);
                let result = budget
                    .spend(work, bytes)
                    .and_then(|()| Analysis::derive(body, input, index, &mut budget, cancel));
                match result {
                    Ok(facts) => Some(facts),
                    Err(error) if error.is_unsupported() => {
                        #[cfg(feature = "jit-dump")]
                        remark(input, index, "initial-analysis", &error);
                        None
                    }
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

    /// Run shared transformations. A current-only proof requires the
    /// original body at the public fallback for a different installation.
    pub fn optimized(
        input: &'a [Option<JitBody>],
        config: OptConfig,
        binding: Binding,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let mut graph = Self::new(input, config, cancel)?;
        {
            #[cfg(feature = "jit-call-controls")]
            let _expansion = timing::nested("expansion");
            graph.expand(binding, cancel)?;
        }
        #[cfg(feature = "jit-call-controls")]
        let _memory = timing::nested("memory");
        graph.memory(binding, cancel)?;
        Ok(graph)
    }

    /// Compiler input indices absorbed into this body, independent of
    /// surviving machine calls. The scope tree includes nested expansions.
    pub fn assumptions(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        self.bodies[index]
            .iter()
            .flat_map(|body| &body.ssa.working.scopes)
            .map(|scope| scope.target)
            .chain(
                self.memory_assumptions
                    .get(&index)
                    .into_iter()
                    .flatten()
                    .copied(),
            )
    }

    pub fn fallback(&self, index: usize) -> Option<&'a JitBody> {
        self.assumptions(index)
            .next()
            .and_then(|_| self.input[index].as_ref())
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

    /// Consume an offline image after all graph-wide transformations.
    /// Release dominance and liveness before queuing any machine work.
    pub fn object_bodies(
        projected: Vec<Option<JitBody>>,
        cancel: &CancellationToken,
    ) -> Result<impl ExactSizeIterator<Item = Option<ObjectInput>>, BackendCompileError> {
        let graph = Graph::optimized(
            &projected,
            OptConfig::default(),
            Binding::Rebindable,
            cancel,
        )?;
        graph.require_all()?;
        // Collecting in place can retain the full Analysis allocation.
        let mut emission = Vec::with_capacity(graph.facts.len());
        for facts in graph.facts {
            emission.push(facts.map(|facts| (facts.has_polls, facts.guards)));
        }
        Ok(graph.bodies.into_iter().zip(emission).map(|(body, facts)| {
            body.map(|body| {
                let (has_polls, guards) = facts.expect("available body has final analysis");
                ObjectInput {
                    body,
                    has_polls,
                    guards,
                }
            })
        }))
    }

    pub fn bodies(&self) -> &[Option<JitBody>] {
        &self.bodies
    }

    pub fn analysis(&self, index: usize) -> Option<&Analysis> {
        self.facts.get(index)?.as_ref()
    }

    /// Apply a scope-preserving edit against a complete snapshot. Reject invalid edits
    /// without publishing any part of the candidate. Passes must reserve
    /// analysis steps and temporary storage before constructing new nodes.
    pub fn edit(
        &mut self,
        index: usize,
        cost: EditCost,
        cancel: &CancellationToken,
        apply: impl FnOnce(&mut JitBody, &Analysis),
    ) -> Result<bool, BackendCompileError> {
        self.edit_with_sources(index, cost, Box::default(), cancel, apply)
    }

    fn edit_with_sources(
        &mut self,
        index: usize,
        cost: EditCost,
        sources: Box<[usize]>,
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
            #[cfg(feature = "jit-dump")]
            remark(
                self.input,
                index,
                "optional-edit",
                "growth, depth or work budget",
            );
            return Ok(false);
        }
        let mut candidate = body.clone();
        apply(
            &mut candidate,
            self.facts[index].as_ref().expect("present body"),
        );
        if candidate.ssa.working != body.ssa.working {
            return Err(invalid("SSA edit changed the checked scope tree"));
        }
        let (new, size) = footprint(&candidate);
        let growth = new.saturating_sub(old);
        if growth > cost.growth || size.saturating_sub(bytes) > cost.bytes {
            #[cfg(feature = "jit-dump")]
            remark(
                self.input,
                index,
                "optional-edit",
                "actual growth exceeds reservation",
            );
            return Ok(false);
        }
        let facts = match Analysis::derive(&candidate, self.input, index, budget, cancel) {
            Ok(facts) => facts,
            Err(error) if error.is_unsupported() => {
                #[cfg(feature = "jit-dump")]
                remark(self.input, index, "optional-edit", &error);
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        let candidate = Candidate {
            body: candidate,
            facts,
            remaining_growth: budget.growth - growth,
            change: Change::PreserveScopes { sources },
        };
        self.commit(index, candidate, cancel)
    }

    fn commit(
        &mut self,
        index: usize,
        candidate: Candidate,
        cancel: &CancellationToken,
    ) -> Result<bool, BackendCompileError> {
        let Candidate {
            body,
            facts,
            remaining_growth,
            change,
        } = candidate;
        if !facts.recoverable(&body, index) {
            #[cfg(feature = "jit-dump")]
            remark(self.input, index, "optional-edit", "unrecoverable frame");
            return Ok(false);
        }
        // Expansion starts from the canonical projection. Ordinary edits must
        // retain dependencies consumed by earlier rewrites of the working body.
        let sources = match change {
            Change::ExpandScopes => Some(Box::default()),
            Change::PreserveScopes { sources } if sources.is_empty() => None,
            Change::PreserveScopes { sources } => {
                let mut merged = sources.into_vec();
                if let Some(previous) = self.memory_assumptions.get(&index) {
                    merged.extend_from_slice(previous);
                    merged.sort_unstable();
                    merged.dedup();
                }
                Some(merged.into_boxed_slice())
            }
        };
        check_cancel(cancel)?;
        // No fallible work after this point. Analysis work is spent even on
        // rejection, but growth is charged only for a published revision.
        if let Some(sources) = sources {
            if sources.is_empty() {
                self.memory_assumptions.remove(&index);
            } else {
                self.memory_assumptions.insert(index, sources);
            }
        }
        self.budgets[index].growth = remaining_growth;
        self.bodies[index] = Some(body);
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
