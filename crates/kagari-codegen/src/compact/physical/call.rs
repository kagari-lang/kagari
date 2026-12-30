//! Shared private handoff. The C entry borrows Runtime banks. Every
//! surviving machine edge uses one ordered set of live inputs and one
//! two-word response, irrespective of how the exact callee was selected.
use crate::{
    compact::{FrameExposure, check_cancel, graph::Graph, invalid},
    diagnostic::BackendCompileError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{
    DirectCall, JitBody, JitCapacity, JitInstruction, LeafExport, NativeEffect, ScalarTerminator,
    text::LiteralSource,
};
use std::{iter, slice};

/// Zero is a private success with an unpublished frame. Every terminal
/// success carries the original word plus one, and a register root can
/// name its source home above that. Even a positive callback failure
/// must be distinguishable from a successful root return.
pub const PENDING: u64 = 0;
pub const PC_BIAS: u64 = 1;
pub const FAILURE: u64 = 1 << 31;

pub fn failure(status: i32) -> u64 {
    (u64::from(status as u32) << 32) | FAILURE
}

pub fn success(pc: usize, home: Option<u32>) -> u64 {
    debug_assert!((pc as u64 + PC_BIAS) < FAILURE);
    (pc as u64 + PC_BIAS) | (u64::from(home.unwrap_or_default()) << 32)
}

/// A proven immutable input prefix can be borrowed until a terminal
/// return. An indirect call need only know that the two bases are present.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Environment {
    pub refs: usize,
    pub scalars: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Context,
    Credit,
    RootBase,
    Depth,
    CaptureRoots,
    CaptureScalars,
    Receiver,
    Root(usize),
    Scalar(usize),
    Reply,
}

#[derive(Clone, Copy)]
pub struct Handoff {
    pub frame: FrameExposure,
    pub environment: Option<Environment>,
    pub receiver: bool,
    refs: usize,
    scalars: usize,
    reply: bool,
}

impl Handoff {
    pub fn framed(self) -> bool {
        self.frame == FrameExposure::DuringCall
    }

    /// A checked import fixes the explicit signature. Capture counts
    /// are private to the selected definition.
    pub fn import(environment: bool, refs: usize, scalars: usize, reply: bool) -> Self {
        Self {
            frame: FrameExposure::Never,
            environment: environment.then(Environment::default),
            receiver: false,
            refs,
            scalars,
            reply,
        }
    }

    fn new(
        body: &JitBody,
        frame: FrameExposure,
        prefix: Option<Environment>,
    ) -> Result<Self, BackendCompileError> {
        let environment = match (body.export_leaf, frame) {
            (_, FrameExposure::DuringCall) => None,
            (
                Some(LeafExport::Closure {
                    refs,
                    scalars,
                    signature,
                    ..
                }),
                _,
            ) => {
                let env = Environment {
                    refs: usize::from(refs),
                    scalars: usize::from(scalars),
                };
                if signature == 0 || prefix.is_some_and(|seen| seen != env) {
                    return Err(invalid("invalid borrowed environment"));
                }
                Some(env)
            }
            _ => prefix,
        };
        let receiver = body.scalar_receiver && frame == FrameExposure::Never;
        let captured = environment.unwrap_or_default();
        if receiver && environment.is_some()
            || captured.refs > body.ref_count
            || captured.scalars + usize::from(receiver) > body.param_count
            || body.param_count > body.slots.len()
        {
            return Err(invalid("inconsistent private parameter prefix"));
        }
        Ok(Self {
            frame,
            environment,
            receiver,
            refs: body.ref_count,
            scalars: body.param_count,
            reply: body.group_result.is_some(),
        })
    }

    pub fn inputs(self) -> impl Iterator<Item = Input> {
        let captured = self.environment.unwrap_or_default();
        let first = captured.scalars + usize::from(self.receiver);
        let frame = [Input::Credit, Input::RootBase, Input::Depth];
        let env = [Input::CaptureRoots, Input::CaptureScalars];
        let root_end = if self.framed() { 0 } else { self.refs };
        iter::once(Input::Context)
            .chain(self.framed().then_some(frame).into_iter().flatten())
            .chain(self.environment.map(|_| env).into_iter().flatten())
            .chain(self.receiver.then_some(Input::Receiver))
            .chain((captured.refs..root_end).map(Input::Root))
            .chain((first..self.scalars).map(Input::Scalar))
            .chain(self.reply.then_some(Input::Reply))
    }
}

#[derive(Clone, Copy)]
pub enum Admission {
    /// The caller's stack bound already includes this terminal edge.
    Reserved,
    Check {
        need: u64,
        cost: u64,
    },
}

pub struct Edge {
    pub pc: usize,
    pub target: usize,
    pub admission: Admission,
    pub repeated: bool,
}

/// Transitive effects of the selected private body, including its cold exits.
/// Valid only for this graph and installation, not a rebound or general entry.
/// These facts do not authorize skipping pending publication or stack admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Effects {
    pub may_collect: bool,
    /// Inspect physical Script callers, independently of scanning GC roots.
    pub may_inspect: bool,
    pub may_reenter: bool,
    /// Mutate existing visible state, not just initialize a fresh object.
    pub may_mutate: bool,
    /// Body failure (including checked traps), not stack admission failure.
    pub may_fail: bool,
    /// Acquire or release scoped Guards.
    pub may_cleanup: bool,
}

impl Default for Effects {
    fn default() -> Self {
        // Sparse entries have no body from which to prove exclusions.
        Self::UNKNOWN
    }
}

impl Effects {
    const NONE: Self = Self {
        may_collect: false,
        may_inspect: false,
        may_reenter: false,
        may_mutate: false,
        may_fail: false,
        may_cleanup: false,
    };

    pub const UNKNOWN: Self = Self {
        may_collect: true,
        may_inspect: true,
        may_reenter: true,
        may_mutate: true,
        may_fail: true,
        may_cleanup: true,
    };

    fn include(&mut self, other: Self) {
        self.may_reenter |= other.may_reenter;
        self.may_collect |= other.may_collect;
        self.may_inspect |= other.may_inspect;
        self.may_mutate |= other.may_mutate;
        self.may_fail |= other.may_fail;
        self.may_cleanup |= other.may_cleanup;
    }

    fn observe(&mut self, op: &JitInstruction, effect: NativeEffect) {
        match op {
            // A Probe's residual call is a separate instruction in the final graph.
            JitInstruction::Probe { .. }
            | JitInstruction::BindArrayLength { .. }
            | JitInstruction::StageRoot { .. }
            | JitInstruction::Literal {
                source: LiteralSource::Static(_),
                ..
            } => {}
            // Even a linked noncollecting reservation can miss. The original
            // constructor allocates but does not invoke user code.
            JitInstruction::Allocate(_)
            | JitInstruction::Construct(_)
            | JitInstruction::ArrayRepeat { .. }
            | JitInstruction::Concat { .. }
            | JitInstruction::Literal { .. } => {
                self.may_collect = true;
                self.may_fail = true;
            }
            // Includes captured and dispatched calls, cold static initializers,
            // opaque effects and replay of a guarded Native operation.
            _ if effect == NativeEffect::Runtime => *self = Self::UNKNOWN,
            _ if effect == NativeEffect::Store => {
                self.may_mutate = true;
                self.may_fail = true;
            }
            JitInstruction::Numeric { .. }
            | JitInstruction::Primitive { .. }
            | JitInstruction::Array { .. }
            | JitInstruction::ProductArray { .. } => self.may_fail = true,
            _ => {}
        }
    }
}

#[derive(Default)]
pub struct Function {
    pub effects: Effects,
    pub handoff: Option<Handoff>,
    pub frame: FrameExposure,
    pub installed: bool,
    /// A private caller cannot renew its own checked descendants.
    pub checks_capacity: bool,
    pub calls: Vec<Edge>,
}

pub struct Schedule {
    pub functions: Vec<Function>,
    /// Every reserved callee precedes all callers that charge it.
    pub order: Vec<usize>,
}

impl Schedule {
    pub fn derive(
        graph: &Graph<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, BackendCompileError> {
        let bodies = graph.bodies();
        let mut functions = Vec::with_capacity(bodies.len());
        let mut pending = vec![Vec::new(); bodies.len()];
        let mut callers = vec![Vec::new(); bodies.len()];
        let mut policy = None;
        for (i, body) in bodies.iter().enumerate() {
            check_cancel(cancel)?;
            functions.push(Function::default());
            let Some(body) = body else { continue };
            let facts = graph.analysis(i).expect("scheduled SSA body");
            let guards = &facts.guards;
            let function = &mut functions[i];
            function.frame = FrameExposure::Never;
            function.effects = Effects {
                may_fail: facts.has_polls,
                ..Effects::NONE
            };
            if *policy.get_or_insert(body.overflow) != body.overflow {
                return Err(invalid("mixed integer policies in one native image"));
            }
            for (id, block) in body.blocks.iter().enumerate() {
                check_cancel(cancel)?;
                function.effects.may_fail |= block.terminator.traps()
                    || matches!(block.terminator, ScalarTerminator::ForLoop { .. });
                if matches!(block.terminator, ScalarTerminator::NativeFailure { .. }) {
                    function.installed = true;
                }
                for op in &block.instructions {
                    check_cancel(cancel)?;
                    // Only an ordinary direct call can inherit its child's
                    // effects and frame decision. Captures and dispatch retain
                    // a Runtime miss even when every selected arm is a leaf.
                    if !matches!(op, JitInstruction::Direct(site) if site.captures.is_none()) {
                        let effect = guards.effect(op);
                        function.effects.observe(op, effect);
                        if effect == NativeEffect::Runtime {
                            function.frame = FrameExposure::DuringCall;
                        }
                    }
                    let sites = match op {
                        JitInstruction::Direct(site) | JitInstruction::Probe { call: site, .. } => {
                            slice::from_ref(site.as_ref())
                        }
                        JitInstruction::Dispatch(group) => group.arms.as_ref(),
                        JitInstruction::Primitive { kind, .. } => {
                            function.installed |= kind.effect() != NativeEffect::Runtime;
                            continue;
                        }
                        _ => continue,
                    };
                    for site in sites {
                        if matches!(op, JitInstruction::Dispatch(_))
                            && site.captures.is_none_or(|c| c.dispatch_tag == 0)
                        {
                            continue;
                        }
                        if bodies.get(site.target).is_some_and(Option::is_some) {
                            pending[i].push((site, facts.dominance.repeated.contains(&id)));
                            callers[site.target].push(i);
                        } else {
                            function.effects = Effects::UNKNOWN;
                            function.frame = FrameExposure::DuringCall;
                        }
                    }
                }
            }
        }
        let mut order = resolve(&mut functions, &pending, &callers, cancel)?;
        order.retain(|&index| bodies[index].is_some());
        let mut environments = vec![None; bodies.len()];
        let mut declared = vec![false; bodies.len()];
        for (i, edges) in pending.into_iter().enumerate() {
            check_cancel(cancel)?;
            let Some(body) = &bodies[i] else { continue };
            declared[i] |= body.export_leaf.is_some() && functions[i].frame == FrameExposure::Never;
            for (site, repeated) in edges {
                check_cancel(cancel)?;
                let target = site.target;
                let child = bodies[target].as_ref().expect("scheduled target");
                let admission = if functions[target].frame == FrameExposure::Never {
                    if let Some(input) = site.captures
                        && (input.refs != 0 || input.scalars != 0)
                    {
                        let env = Environment {
                            refs: usize::from(input.refs),
                            scalars: usize::from(input.scalars),
                        };
                        if environments[target]
                            .replace(env)
                            .is_some_and(|prior| prior != env)
                        {
                            return Err(invalid("conflicting capture prefixes"));
                        }
                    }
                    Admission::Reserved
                } else {
                    let Some((need, cost)) = JitCapacity::frame(body, site, child) else {
                        functions[i].effects = Effects::UNKNOWN;
                        continue;
                    };
                    functions[i].checks_capacity = true;
                    Admission::Check { need, cost }
                };
                declared[target] = true;
                functions[i].calls.push(Edge {
                    pc: site.pc,
                    target,
                    admission,
                    repeated,
                });
            }
            let calls = &mut functions[i].calls;
            let key = |e: &Edge| (e.pc, e.target);
            calls.sort_unstable_by_key(key);
            if calls.windows(2).any(|w| key(&w[0]) == key(&w[1])) {
                return Err(invalid("duplicate native target at one PC"));
            }
        }
        propagate(&mut functions, &callers, cancel)?;
        for (i, plan) in functions.iter_mut().enumerate() {
            check_cancel(cancel)?;
            if declared[i] {
                plan.handoff = Some(Handoff::new(
                    bodies[i].as_ref().expect("declared target"),
                    plan.frame,
                    environments[i],
                )?);
            }
        }
        Ok(Self { functions, order })
    }
}

/// Unlike stack peaks, a recursive component starts with just its local
/// effects. Revisit callers (including framed ones) only as facts grow.
fn propagate(
    functions: &mut [Function],
    callers: &[Vec<usize>],
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    let mut work = Vec::new();
    let mut queued = vec![false; functions.len()];
    for (i, f) in functions.iter_mut().enumerate() {
        check_cancel(cancel)?;
        // Close local seeds once. Union preserves this implication.
        if f.effects.may_reenter {
            f.effects.may_collect = true;
            f.effects.may_inspect = true;
        }
        if f.effects != Effects::NONE && !callers[i].is_empty() {
            work.push(i);
            queued[i] = true;
        }
    }
    while let Some(child) = work.pop() {
        queued[child] = false;
        let effects = functions[child].effects;
        for &parent in &callers[child] {
            check_cancel(cancel)?;
            let summary = &mut functions[parent].effects;
            let before = *summary;
            summary.include(effects);
            if before != *summary && !queued[parent] && !callers[parent].is_empty() {
                work.push(parent);
                queued[parent] = true;
            }
        }
    }
    Ok(())
}

/// A store alone cannot publish a frame. A recursive cycle has no
/// finite stack peak, including for an otherwise local operation.
fn resolve(
    functions: &mut [Function],
    pending: &[Vec<(&DirectCall, bool)>],
    callers: &[Vec<usize>],
    cancel: &CancellationToken,
) -> Result<Vec<usize>, BackendCompileError> {
    let mut order = Vec::with_capacity(functions.len());
    let mut remaining = vec![0; functions.len()];
    for (i, f) in functions.iter().enumerate() {
        check_cancel(cancel)?;
        if f.frame == FrameExposure::Never {
            // Count sites, including repeated targets.
            remaining[i] = pending[i].len();
            if remaining[i] == 0 {
                order.push(i);
            }
        }
    }
    let mut cursor = 0;
    while let Some(&child) = order.get(cursor) {
        for &parent in &callers[child] {
            check_cancel(cancel)?;
            if functions[parent].frame == FrameExposure::DuringCall {
                continue;
            }
            remaining[parent] -= 1;
            if remaining[parent] == 0 {
                order.push(parent);
            }
        }
        cursor += 1;
    }
    for (i, f) in functions.iter_mut().enumerate() {
        check_cancel(cancel)?;
        if f.frame == FrameExposure::DuringCall || remaining[i] != 0 {
            f.frame = FrameExposure::DuringCall;
            order.push(i);
        }
    }
    Ok(order)
}

#[cfg(test)]
mod tests;

/// The offline emitter currently admits only complete scalar call DAGs.
/// A missing core, a staged root or a cycle retains the physical C transfer.
/// A public entry which cannot transfer may keep its local roots in SSA.
pub struct Offline<'a> {
    pub physical: bool,
    pub core: Option<Handoff>,
    pub callees: &'a [Option<Handoff>],
}

impl Function {
    pub fn offline<'a>(&self, body: &JitBody, emitted: &'a [Option<Handoff>]) -> Offline<'a> {
        let physical = self.frame == FrameExposure::DuringCall
            || (!self.calls.is_empty() && body.banked())
            || self.calls.iter().any(|edge| emitted[edge.target].is_none());
        // A scalar first parameter can also serve as a dispatch receiver.
        // Offline cores have only direct callers and no root bank, so both
        // the adapter and its callers pass it at its declared scalar width.
        let core = self
            .handoff
            .filter(|h| !physical && !body.banked() && h.environment.is_none())
            .map(|h| Handoff {
                receiver: false,
                ..h
            });
        Offline {
            physical,
            core,
            callees: emitted,
        }
    }
}
