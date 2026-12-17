//! Declare and link the calls left by shared SSA optimization.
//! Every site is keyed by its working instruction and exact target.
use super::{
    abi::{self, Entry, Environment, Target},
    check_cancel,
    column::Tables,
};
use crate::internal_error;
use cranelift_codegen::ir::Endianness;
use cranelift_module::Module;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{
        FrameExposure,
        effects::{self, Summary},
        graph::{Graph, Polls},
    },
    diagnostic::BackendCompileError,
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{DirectCall, JitBody, JitCapacity, JitInstruction, NativeEffect, ScalarTerminator},
};
use std::slice;

#[derive(Clone, Copy)]
pub(super) enum Admission {
    /// The caller's final bound includes this terminal machine call.
    Reserved,
    Check {
        need: u64,
        cost: Option<u64>,
    },
}

impl Admission {
    fn framed(caller: &JitBody, site: &DirectCall, child: &JitBody) -> Option<Self> {
        let (need, cost) = JitCapacity::frame(caller, site, child)?;
        Some(Self::Check {
            need,
            cost: Some(cost),
        })
    }
}

pub(super) struct Call(pub(super) Target, pub(super) Admission);

#[derive(Default)]
pub(super) struct Plan {
    pub(super) polls: Polls,
    pub(super) direct_heap: bool,
    /// Only a linked current entry can receive a reservation callback.
    pub(super) may_reserve: bool,
    pub(super) installed: bool,
    pub(super) summary: Summary,
    pub(super) entry: Entry,
    pub(super) core: Option<Target>,
    pub(super) calls: Vec<(Site, Call)>,
    literals: Option<u32>,
    exposure: FrameExposure,
}

// Word PC within this caller, then the concrete target in the same image.
type Site = (usize, usize);

impl Plan {
    /// Both object and JIT emission use the target module's heap layout.
    pub(super) fn direct_heap(module: &impl Module) -> bool {
        let isa = module.isa();
        isa.pointer_bytes() == 8 && isa.endianness() == Endianness::Little
    }

    pub(super) fn new(direct_heap: bool, polls: Polls) -> Self {
        Self {
            polls,
            direct_heap,
            ..Self::default()
        }
    }

    fn scan(
        &mut self,
        module: &mut impl Module,
        body: &JitBody,
        tables: &mut Tables,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        for block in &body.blocks {
            check_cancel(cancel)?;
            match &block.terminator {
                ScalarTerminator::Select(select) => tables.define(module, select, cancel)?,
                ScalarTerminator::NativeFailure { .. } if self.direct_heap => {
                    self.installed = true;
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn route(&self, site: &DirectCall) -> Option<&Call> {
        let index = self
            .calls
            .binary_search_by_key(&(site.pc, site.target), |(key, _)| *key)
            .ok()?;
        Some(&self.calls[index].1)
    }

    pub(super) fn reserved_children(&self) -> impl Iterator<Item = usize> + '_ {
        self.calls.iter().filter_map(|&((_, child), ref route)| {
            matches!(route, Call(_, Admission::Reserved)).then_some(child)
        })
    }

    fn declare(
        &mut self,
        module: &mut impl Module,
        body: &JitBody,
        cancel: &CancellationToken,
    ) -> Result<Target, BackendCompileError> {
        if let Some(core) = self.core {
            return Ok(core);
        }
        let core = abi::declare_core(
            module,
            body,
            self.literals,
            self.exposure,
            &self.entry,
            cancel,
        )?;
        self.core = Some(core);
        Ok(core)
    }
}

#[derive(Default)]
pub(super) struct Compilation {
    pub(super) plans: Vec<Plan>,
    pub(super) tables: Tables,
    /// Every reserved callee precedes all callers that charge it.
    pub(super) stack_order: Vec<usize>,
}

pub(super) fn prepare(
    module: &mut impl Module,
    graph: &Graph<'_>,
    cancel: &CancellationToken,
) -> Result<Compilation, BackendCompileError> {
    let bodies = graph.bodies();
    let mut tables = Tables::default();
    let direct_heap = Plan::direct_heap(module);
    let mut plans: Vec<_> = (0..bodies.len())
        .map(|index| Plan {
            may_reserve: direct_heap,
            ..Plan::new(
                direct_heap,
                graph
                    .analysis(index)
                    .map(|facts| facts.polls.clone())
                    .unwrap_or_default(),
            )
        })
        .collect();
    let mut overflow = None;
    for (i, body) in bodies.iter().enumerate() {
        check_cancel(cancel)?;
        let Some(body) = body else { continue };
        if *overflow.get_or_insert(body.overflow) != body.overflow {
            return Err(internal_error("mixed integer policies in one JIT image"));
        }
        plans[i].scan(module, body, &mut tables, cancel)?;
    }
    if !direct_heap {
        return Ok(Compilation {
            plans,
            tables,
            stack_order: Vec::new(),
        });
    }
    // A surviving call may have to
    // publish even if the child itself needs no frame. Its declaration
    // can depend on a later body, including across a recursive cycle.
    let summaries = effects::summarize(graph, cancel)?.bodies;
    for (plan, summary) in plans.iter_mut().zip(summaries) {
        plan.summary = summary;
    }
    let mut pending = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        check_cancel(cancel)?;
        let Some(body) = body else { continue };
        // A committed store is visible but cannot publish a frame. The
        // terminal status carries subsequent traps without replay. Keep
        // the Store effect for alias, motion and speculative decisions.
        if plans[i].summary.effect() != NativeEffect::Runtime {
            plans[i].exposure = FrameExposure::Never;
        }
        let mut calls = Vec::new();
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            check_cancel(cancel)?;
            let sites = match op {
                JitInstruction::Direct(site) => slice::from_ref(site.as_ref()),
                JitInstruction::Dispatch(group) => group.arms.as_ref(),
                JitInstruction::Primitive { kind, .. }
                    if kind.effect() != NativeEffect::Runtime =>
                {
                    plans[i].installed = true;
                    continue;
                }
                JitInstruction::Literal { owner, .. } => {
                    plans[i].literals = Some(*owner);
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
                    calls.push(site);
                } else {
                    plans[i].exposure = FrameExposure::DuringCall;
                }
            }
        }
        pending.push((i, body, calls));
    }
    let stack_order = resolve_exposure(&pending, &mut plans, cancel)?;
    for (i, body, calls) in pending {
        check_cancel(cancel)?;
        link_calls(module, i, body, calls, bodies, &mut plans, cancel)?;
    }
    Ok(Compilation {
        plans,
        tables,
        stack_order,
    })
}

type Pending<'a> = Vec<&'a DirectCall>;

/// Close the unframed proof over surviving direct edges. Calls left by
/// the expansion budget alone need no publication. A cycle has no finite
/// peak, so neither it nor a caller that reaches it can be discharged.
fn resolve_exposure(
    pending: &[(usize, &JitBody, Pending<'_>)],
    plans: &mut [Plan],
    cancel: &CancellationToken,
) -> Result<Vec<usize>, BackendCompileError> {
    if EXECUTION_CANCELLATION {
        return Ok(Vec::new());
    }
    let mut callers = vec![Vec::new(); plans.len()];
    let mut unresolved = vec![0usize; plans.len()];
    let mut order = Vec::with_capacity(pending.len());
    for &(i, _, ref calls) in pending {
        check_cancel(cancel)?;
        if plans[i].exposure == FrameExposure::DuringCall {
            continue;
        }
        unresolved[i] = calls.len();
        if unresolved[i] == 0 {
            order.push(i);
        }
        for call in calls {
            check_cancel(cancel)?;
            callers[call.target].push(i);
        }
    }
    let mut cursor = 0;
    while cursor < order.len() {
        for &caller in &callers[order[cursor]] {
            check_cancel(cancel)?;
            unresolved[caller] -= 1;
            if unresolved[caller] == 0 {
                order.push(caller);
            }
        }
        cursor += 1;
    }
    // Framed callers may still reserve unframed siblings. Charge them
    // after all unframed peaks, independently of wire order.
    for &(i, _, ref calls) in pending {
        check_cancel(cancel)?;
        // Choose the same borrowed environment for every surviving
        // edge before declaring any cores, including forward references.
        for site in calls {
            check_cancel(cancel)?;
            if let Some(input) = site.captures
                && (input.refs != 0 || input.scalars != 0)
                && unresolved[site.target] == 0
                && plans[site.target].exposure == FrameExposure::Never
            {
                plans[site.target].entry = Entry::Closure(Environment {
                    refs: usize::from(input.refs),
                    scalars: usize::from(input.scalars),
                });
            }
        }
        if unresolved[i] != 0 || plans[i].exposure == FrameExposure::DuringCall {
            plans[i].exposure = FrameExposure::DuringCall;
            order.push(i);
        }
    }
    Ok(order)
}

/// All entry obligations are now fixed, even for forward references.
fn link_calls(
    module: &mut impl Module,
    i: usize,
    body: &JitBody,
    pending: Pending<'_>,
    bodies: &[Option<JitBody>],
    plans: &mut [Plan],
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    let export = body.export_leaf.is_some()
        && !EXECUTION_CANCELLATION
        && plans[i].exposure == FrameExposure::Never;
    if export {
        plans[i].declare(module, body, cancel)?;
    }
    for site in pending {
        check_cancel(cancel)?;
        let child = bodies[site.target].as_ref().expect("available target");
        let need = match plans[site.target].exposure {
            FrameExposure::Never if !EXECUTION_CANCELLATION => Admission::Reserved,
            // Zero machine credit makes the original call own the poll.
            FrameExposure::Never => Admission::Check {
                need: JitCapacity::demand(0, 1, [0, 0]).expect("one machine frame"),
                cost: None,
            },
            FrameExposure::DuringCall => {
                let Some(admission) = Admission::framed(body, site, child) else {
                    continue;
                };
                admission
            }
        };
        let target = plans[site.target].declare(module, child, cancel)?;
        plans[i]
            .calls
            .push(((site.pc, site.target), Call(target, need)));
    }
    let calls = &mut plans[i].calls;
    calls.sort_unstable_by_key(|(key, _)| *key);
    if calls.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(internal_error(
            "duplicate Compact JIT call target at one PC",
        ));
    }
    Ok(())
}
