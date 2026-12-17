//! Choose the outermost expansions before declaring private machine entries.
//! The immutable plan belongs to this one image build. A site is identified
//! by its original instruction PC and, for dispatch, its exact target.
use super::{
    abi::{self, Target},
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
        effects::{self, Closures, Summary},
        objects,
    },
    diagnostic::BackendCompileError,
};
#[cfg(feature = "jit-dump")]
use kagari_exec::jit::CallTarget;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    jit::{
        DirectCall, EnumOp, FieldShape, Home, InlineBody, InlineCall, InstalledOp, JitBody,
        JitCapacity, JitInstruction, JitSlot, JumpKind, NativeEffect, ScalarTerminator, Transfer,
    },
};
#[cfg(feature = "jit-call-controls")]
use std::env;
#[cfg(feature = "jit-dump")]
use std::fmt::Write;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    mem, slice,
};

pub(super) const REGION_BUDGET: usize = 128;
pub(super) const MAX_LEVELS: usize = 3;

// Bound duplicated variables when expanding a region.
const REGION_VARIABLES: usize = 32;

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
        // Only the selected child's locals displace its descendants.
        // Its outgoing windows must fit but remain available to them.
        let bank = |base: u16, locals: usize, prefix: usize, outgoing: usize| {
            let start = usize::from(base).checked_sub(locals)?;
            let used = start.checked_add(prefix)?;
            let end = used.checked_add(outgoing)?;
            Some((u32::try_from(used).ok()?, u32::try_from(end).ok()?))
        };
        let (refs, rend) = bank(
            site.args.ref_base,
            caller.refs.len(),
            child.refs.len(),
            child.outgoing_refs,
        )?;
        let (scalars, send) = bank(
            site.args.scalars.base,
            caller.slots.len(),
            child.slots.len(),
            child.outgoing_scalars,
        )?;
        Some(Self::Check {
            need: JitCapacity::demand(1, 1, [rend, send])?,
            cost: Some(JitCapacity::demand(1, 1, [refs, scalars])?),
        })
    }
}

pub(super) enum Call {
    /// The entire region can only return or deliver a native trap.
    Terminal(Box<[DirectCall]>),
    Expand {
        defer_entry: bool,
    },
    Machine(Target, Admission, Option<Box<Path>>),
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) enum Expansion {
    #[default]
    None,
    Acyclic,
    Loop,
}

#[derive(Default)]
pub(super) struct Plan {
    #[cfg(feature = "jit-dump")]
    pub(super) remarks: Option<String>,
    pub(super) direct_heap: bool,
    /// Only a linked current entry can receive a reservation callback.
    pub(super) may_reserve: bool,
    pub(super) expansion: Expansion,
    pub(super) summary: Summary,
    pub(super) fields: BTreeMap<u16, usize>,
    pub(super) core: Option<Target>,
    pub(super) calls: Vec<(Site, Call)>,
    local_scalars: u8,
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

    pub(super) fn new(direct_heap: bool) -> Self {
        Self {
            direct_heap,
            ..Self::default()
        }
    }

    // Only locals create fresh scalar variables. Captures also materialize
    // new values on entry, whereas explicit inputs reuse the caller's SSA.
    fn exceeds_scalar_limit(&self, site: &DirectCall) -> bool {
        let captures = site
            .captures
            .map_or(0, |inputs| usize::from(inputs.scalars));
        usize::from(self.local_scalars) + captures > REGION_VARIABLES
    }

    fn scan(
        &mut self,
        module: &mut impl Module,
        body: &JitBody,
        tables: &mut Tables,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        // Qualification can visit the same callee through many callers
        // and nested paths. Reference definitions reuse their root homes.
        if self.direct_heap && !EXECUTION_CANCELLATION && body.ssa.homes.len() > REGION_VARIABLES {
            for home in body.ssa.homes.iter().skip(body.param_count) {
                check_cancel(cancel)?;
                if matches!(home, Home::Scalar(_)) {
                    self.local_scalars += 1;
                    if usize::from(self.local_scalars) > REGION_VARIABLES {
                        break;
                    }
                }
            }
        }
        for block in &body.blocks {
            check_cancel(cancel)?;
            match &block.terminator {
                ScalarTerminator::Select(select) => tables.define(module, select, cancel)?,
                ScalarTerminator::NativeFailure { .. } if self.direct_heap => {
                    self.expansion = Expansion::Acyclic;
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

    /// A returning miss may have called a successor implementation.
    pub(super) fn binds_direct(&self, previous: Option<&JitInstruction>, expanded: bool) -> bool {
        let Some(JitInstruction::Direct(site)) = previous else {
            return false;
        };
        expanded
            || matches!(
                self.route(site),
                Some(Call::Terminal(_) | Call::Machine(_, Admission::Reserved, _))
            )
    }

    pub(super) fn reserved_children(&self) -> impl Iterator<Item = usize> + '_ {
        self.calls.iter().filter_map(|&((_, child), ref route)| {
            matches!(route, Call::Machine(_, Admission::Reserved, _)).then_some(child)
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
        let core = abi::declare_core(module, body, self.literals, self.exposure, cancel)?;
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
    bodies: &[Option<JitBody>],
    cancel: &CancellationToken,
    #[cfg(feature = "jit-dump")] record: bool,
) -> Result<Compilation, BackendCompileError> {
    let mut tables = Tables::default();
    let direct_heap = Plan::direct_heap(module);
    let mut plans: Vec<_> = (0..bodies.len())
        .map(|_| Plan {
            #[cfg(feature = "jit-dump")]
            remarks: record.then(String::new),
            may_reserve: direct_heap,
            ..Plan::new(direct_heap)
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
    // Resolve complete expansions first. A surviving call may have to
    // publish even if the child itself needs no frame. Its declaration
    // can depend on a later body, including across a recursive cycle.
    let summaries = effects::summarize(bodies, cancel)?.bodies;
    for (plan, summary) in plans.iter_mut().zip(summaries) {
        plan.summary = summary;
    }
    let expand = !EXECUTION_CANCELLATION;
    #[cfg(feature = "jit-call-controls")]
    let expand = expand && env::var_os("KAGARI_JIT_NO_REGIONS").is_none();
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
        let calls = select_expansions(i, body, bodies, &mut plans, expand, cancel)?;
        pending.push((i, body, calls));
    }
    // Select exact expansions across the image before spending any
    // growth on predictions derived from those same incoming edges.
    // Partial expansions retain a callable fallback.
    if pending
        .iter()
        .any(|(_, _, calls)| !calls.predictions.is_empty())
    {
        let mut needed = vec![false; plans.len()];
        for (_, _, calls) in &pending {
            check_cancel(cancel)?;
            for &(site, _) in &calls.surviving {
                check_cancel(cancel)?;
                if site.args.roots != 0 {
                    needed[site.target] = true;
                }
            }
        }
        for (i, body, calls) in &mut pending {
            check_cancel(cancel)?;
            if needed[*i] && !calls.predictions.is_empty() {
                let predictions = mem::take(&mut calls.predictions);
                select_sites(
                    *i,
                    body,
                    bodies,
                    &mut plans,
                    calls,
                    predictions.into_iter().map(|op| (false, op)),
                    cancel,
                )?;
            }
        }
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

struct Pending<'a> {
    // A zero growth allowance still admits shrinking and free expansions.
    expand: bool,
    remaining: usize,
    surviving: Vec<(&'a DirectCall, bool)>,
    predictions: Vec<&'a JitInstruction>,
}

/// Choose complete regions using installed effects, independent of declaration order.
fn select_expansions<'a>(
    i: usize,
    body: &'a JitBody,
    bodies: &[Option<JitBody>],
    plans: &mut [Plan],
    expand: bool,
    cancel: &CancellationToken,
) -> Result<Pending<'a>, BackendCompileError> {
    let mut pending = Pending {
        expand,
        remaining: REGION_BUDGET,
        surviving: Vec::new(),
        predictions: Vec::new(),
    };
    // A standalone callee loses the caller's exact argument and needs
    // Runtime for its callback. Try to remove that boundary before
    // spending the same growth budget on ordinary machine edges.
    let ops = body.blocks.iter().flat_map(|b| &b.instructions);
    let forwarded = plans[i]
        .summary
        .closures
        .has_bindings()
        .then(|| ops.clone());
    let first = forwarded.into_iter().flatten().map(|op| (true, op));
    let mut predictions = Vec::new();
    let ordinary = ops.filter(|op| {
        if matches!(op, JitInstruction::Dispatch(group) if group.from_input) {
            predictions.push(*op);
            return false;
        }
        true
    });
    select_sites(
        i,
        body,
        bodies,
        plans,
        &mut pending,
        first.chain(ordinary.map(|op| (false, op))),
        cancel,
    )?;
    pending.predictions = predictions;
    Ok(pending)
}

fn select_sites<'a>(
    i: usize,
    body: &'a JitBody,
    bodies: &[Option<JitBody>],
    plans: &mut [Plan],
    pending: &mut Pending<'a>,
    ops: impl Iterator<Item = (bool, &'a JitInstruction)>,
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    let mut factories = Vec::new();
    let mut remaining = pending.remaining;
    for (binding_pass, op) in ops {
        check_cancel(cancel)?;
        if binding_pass && !matches!(op, JitInstruction::Direct(site) if site.args.roots != 0) {
            continue;
        }
        let (sites, dynamic) = match op {
            #[cfg(feature = "jit-dump")]
            JitInstruction::Call(site) if matches!(site.target, CallTarget::Closure(_)) => {
                if let Some(log) = &mut plans[i].remarks {
                    writeln!(
                        log,
                        "stage=plan rule=region wire={i} pc={} \
                                outcome=missed reason=dynamic_receiver receiver={:?}",
                        site.pc, site.target,
                    )
                    .unwrap();
                }
                continue;
            }
            JitInstruction::Direct(site) => (slice::from_ref(site.as_ref()), false),
            JitInstruction::Dispatch(group) => (group.arms.as_ref(), true),
            // Only the current entry may assume the installed adapter.
            JitInstruction::Primitive { kind, .. } if kind.effect() != NativeEffect::Runtime => {
                if plans[i].expansion == Expansion::None {
                    plans[i].expansion = Expansion::Acyclic;
                }
                continue;
            }
            // All verified literal indices in this body use one table.
            JitInstruction::Literal { owner, .. } => {
                plans[i].literals = Some(*owner);
                continue;
            }
            _ => continue,
        };
        for site in sites {
            // Untagged arms use the original call. A proven Direct
            // constructor needs no tag, even when it has captures.
            if dynamic && site.captures.is_none_or(|c| c.dispatch_tag == 0) {
                continue;
            }
            let Some(Some(child)) = bodies.get(site.target) else {
                #[cfg(feature = "jit-dump")]
                if let Some(log) = &mut plans[i].remarks {
                    writeln!(
                        log,
                        "stage=plan rule=region wire={i} pc={} target={} guarded={dynamic} \
                         outcome=missed reason=missing_body",
                        site.pc, site.target,
                    )
                    .unwrap();
                }
                plans[i].exposure = FrameExposure::DuringCall;
                continue;
            };
            // Charge only growth. A full expansion replaces one operation.
            // Neither a rejected candidate nor a shrinking one can fund
            // a larger expansion at another site.
            let mut budget = remaining + 1;
            let bind = |plans: &[Plan]| {
                if !dynamic && site.captures.is_none() {
                    plans[i]
                        .summary
                        .closures
                        .bind(body, site, child, &plans[site.target].summary)
                } else {
                    None
                }
            };
            let bindings = bind(plans);
            if binding_pass != bindings.as_ref().is_some_and(Closures::has_bindings) {
                continue;
            }
            let ordered = bindings.is_some();
            // Runtime grants no private machine credit with cancellation.
            // An expansion takes no machine credit and would skip its poll.
            if pending.expand
                && let Some(effects) = qualify(bodies, plans, site, bindings, &mut budget, None)
            {
                #[cfg(feature = "jit-dump")]
                if let Some(log) = &mut plans[i].remarks {
                    writeln!(
                        log,
                        "stage=plan rule=region wire={i} pc={} target={} guarded={dynamic} \
                                forwarded={binding_pass} \
                                outcome=applied reason=qualified selected={} growth={} \
                                available={remaining} limit={REGION_BUDGET}",
                        site.pc,
                        site.target,
                        effects.selections.len(),
                        remaining.saturating_sub(budget),
                    )
                    .unwrap();
                }
                remaining = remaining.min(budget);
                let plan = &mut plans[i];
                if effects.has_loop {
                    plan.expansion = Expansion::Loop;
                } else if plan.expansion == Expansion::None {
                    plan.expansion = Expansion::Acyclic;
                }
                let route = if ordered {
                    Call::Terminal(effects.selections.into_boxed_slice())
                } else {
                    if !dynamic && !effects.skipped && matches!(site.result, JitSlot::Root(_)) {
                        factories.push((plan.calls.len(), site));
                    }
                    plan.exposure = FrameExposure::DuringCall;
                    Call::Expand {
                        defer_entry: effects.prefix != 0,
                    }
                };
                plan.calls.push(((site.pc, site.target), route));
            } else {
                if EXECUTION_CANCELLATION {
                    plans[i].exposure = FrameExposure::DuringCall;
                }
                #[cfg(feature = "jit-dump")]
                if plans[i].remarks.is_some() {
                    // Replay only the pure eligibility check, never install
                    // the result. A small remaining budget alone proves nothing.
                    let mut full = REGION_BUDGET + 1;
                    let reason = if EXECUTION_CANCELLATION {
                        "cancellation_poll"
                    } else if !pending.expand {
                        "regions_disabled"
                    } else if remaining < REGION_BUDGET
                        && qualify(bodies, plans, site, bind(plans), &mut full, None).is_some()
                    {
                        "growth_budget"
                    } else if plans[site.target].exceeds_scalar_limit(site) {
                        "scalar_limit"
                    } else if site.args.roots != 0 && !site.args.deferred {
                        "published_arguments"
                    } else {
                        "region_ineligible"
                    };
                    if let Some(log) = &mut plans[i].remarks {
                        writeln!(
                            log,
                            "stage=plan rule=region wire={i} pc={} target={} guarded={dynamic} \
                                forwarded={binding_pass} \
                                outcome=missed reason={reason} \
                                available={remaining} limit={REGION_BUDGET}",
                            site.pc, site.target,
                        )
                        .unwrap();
                    }
                }
                pending.surviving.push((site, dynamic));
            }
        }
    }
    if !factories.is_empty() {
        let mut terminal = BTreeSet::new();
        for &((pc, _), ref route) in &plans[i].calls {
            check_cancel(cancel)?;
            if matches!(route, Call::Terminal(_)) {
                terminal.insert(pc);
            }
        }
        let replacements = objects::promote(
            body,
            bodies,
            |index| &plans[index].summary,
            i,
            factories.into_iter(),
            &terminal,
            cancel,
        )
        .map_err(|_| internal_error("Compact native compilation cancelled"))?;
        for object in replacements {
            check_cancel(cancel)?;
            plans[i].calls[object.producer].1 = Call::Terminal(Box::default());
            plans[i].fields.insert(object.home, object.words);
        }
    }
    pending.remaining = remaining;
    Ok(())
}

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
        unresolved[i] = calls.surviving.len();
        if unresolved[i] == 0 {
            order.push(i);
        }
        for (call, _) in &calls.surviving {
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
    for &(i, _, _) in pending {
        check_cancel(cancel)?;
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
    let Pending {
        mut remaining,
        surviving,
        ..
    } = pending;
    // Keep the public result pointer out of an expanded loop.
    // A different batch can still call a target fully expanded in this image.
    let export = body.export_leaf.is_some()
        && !EXECUTION_CANCELLATION
        && plans[i].exposure == FrameExposure::Never;
    if plans[i].expansion == Expansion::Loop || export {
        plans[i].declare(module, body, cancel)?;
    }
    let mut chains = Vec::new();
    let mut branches = Vec::new();
    for (site, dynamic) in surviving {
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
        if !dynamic && pending.expand {
            let candidate = (plans[i].calls.len(), site);
            if child.blocks.len() == 1 {
                chains.push(candidate);
            } else if forwarder(body).is_none_or(|next| next.pc != site.pc) {
                // Skip only the final edge into the conditional
                // body. Earlier links can bypass the whole chain.
                branches.push(candidate);
            }
        }
        let target = plans[site.target].declare(module, child, cancel)?;
        plans[i]
            .calls
            .push(((site.pc, site.target), Call::Machine(target, need, None)));
    }
    // Complete expansions keep priority. A failed partial expansion
    // enters its existing machine edge before any effect can commit.
    for (index, site) in chains.into_iter().chain(branches) {
        check_cancel(cancel)?;
        let mut budget = remaining;
        if let Some(path) = Path::choose(bodies, site, budget)
            && let Some(effects) = qualify(bodies, plans, site, None, &mut budget, Some(&path))
            && !effects.has_loop
        {
            remaining = budget;
            let plan = &mut plans[i];
            if plan.expansion == Expansion::None {
                plan.expansion = Expansion::Acyclic;
            }
            let Call::Machine(_, _, partial) = &mut plan.calls[index].1 else {
                unreachable!()
            };
            *partial = Some(Box::new(path));
        }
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

/// A successful fallback can return a value outside the inline computation's
/// range. Isolate the rest of that loop when only scalar work would be copied.
pub(super) struct InlineLoop<'a> {
    pub(super) before: &'a [JitInstruction],
    pub(super) site: &'a InlineCall,
    pub(super) after: &'a [JitInstruction],
    pub(super) latch: Option<usize>,
}

impl<'a> InlineLoop<'a> {
    pub(super) fn select(body: &'a JitBody, head: usize, budget: &mut usize) -> Option<Self> {
        let block = &body.blocks[head];
        let ops = &block.instructions;
        let mut left = budget.checked_sub(ops.len() + 1)?;
        let scalar = |op: &JitInstruction| {
            matches!(
                op,
                JitInstruction::Constant { .. }
                    | JitInstruction::Copy { .. }
                    | JitInstruction::Numeric { .. }
            )
        };
        let back = |i: usize| {
            matches!(
                body.blocks.get(i).map(|b| &b.terminator),
                Some(ScalarTerminator::Jump { target, kind: JumpKind::BackEdge(_) }) if *target == head
            )
        };
        // A fused increment or a separate, polled latch. Keep every
        // other entry and exit on the original blocks.
        let latch = match block.terminator {
            ScalarTerminator::ForLoop { back, exit, .. } if back == head && exit != head => None,
            ScalarTerminator::Branch { yes, no, .. } => {
                let index = match (back(yes), back(no)) {
                    (true, false) => yes,
                    (false, true) => no,
                    _ => return None,
                };
                let end = &body.blocks[index];
                left = left.checked_sub(end.instructions.len() + 1)?;
                if !end.instructions.iter().all(scalar) {
                    return None;
                }
                Some(index)
            }
            _ => return None,
        };
        let index = ops.iter().position(|op| !scalar(op))?;
        let JitInstruction::Inline(site) = &ops[index] else {
            return None;
        };
        let after = &ops[index + 1..];
        if !matches!(site.body, InlineBody::Scalar { .. }) || !after.iter().all(scalar) {
            return None;
        }
        *budget = left;
        Some(Self {
            before: &ops[..index],
            site,
            after,
            latch,
        })
    }
}

fn forwarder(body: &JitBody) -> Option<&DirectCall> {
    let [block] = &body.blocks[..] else {
        return None;
    };
    let JitInstruction::Direct(site) = block.instructions.last()? else {
        return None;
    };
    matches!(block.terminator, ScalarTerminator::Return { .. }).then_some(site.as_ref())
}

/// Follow a conditional call in the callee or its terminal forwarding chain.
/// Select one acyclic sequence of blocks ending at a commit.
pub(super) struct Path {
    target: usize,
    blocks: Box<[usize]>,
}

impl Path {
    pub(super) fn blocks(&self, site: &DirectCall) -> Option<&[usize]> {
        (self.target == site.target).then_some(&self.blocks)
    }

    // Seek an unambiguous route around a conditional call. Follow only
    // terminal forwarders. Each rejected edge remains a pre-commit miss.
    fn choose<'a>(
        bodies: &'a [Option<JitBody>],
        mut site: &'a DirectCall,
        budget: usize,
    ) -> Option<Self> {
        for _ in 0..MAX_LEVELS {
            let body = bodies.get(site.target)?.as_ref()?;
            let blocks = &body.blocks;
            if blocks.len() > budget {
                return None;
            }
            if let Some(next) = forwarder(body) {
                site = next;
                continue;
            }
            let mut path = Vec::new();
            let mut next = 0;
            let mut bypass = false;
            loop {
                // Each successor is deterministic. A longer path repeats
                // a block and therefore cannot reach a first return.
                if path.len() == blocks.len() {
                    return None;
                }
                path.push(next);
                let block = blocks.get(next)?;
                next = match block.terminator {
                    ScalarTerminator::Return { .. } => break,
                    ScalarTerminator::Jump {
                        target,
                        kind: JumpKind::Forward | JumpKind::Fallthrough,
                    } => target,
                    ScalarTerminator::Branch { yes, no, .. } => {
                        // The selected path has no outgoing call. Prefer a
                        // continuation over an empty return, then check the
                        // complete path with the same budget and alias proof.
                        let mut priority = |id: usize| {
                            let block = blocks.get(id)?;
                            if block.terminator.traps() {
                                return Some(0);
                            }
                            if block.instructions.len() > budget {
                                return None;
                            }
                            if block.instructions.iter().any(|op| {
                                matches!(
                                    op,
                                    JitInstruction::Direct(_)
                                        | JitInstruction::Dispatch(_)
                                        | JitInstruction::Call(_)
                                )
                            }) {
                                bypass = true;
                                return Some(0);
                            }
                            let empty_exit = block.instructions.is_empty()
                                && matches!(block.terminator, ScalarTerminator::Return { .. });
                            Some(if empty_exit { 1 } else { 2 })
                        };
                        let (a, b) = (priority(yes)?, priority(no)?);
                        if a == b {
                            return None;
                        }
                        if a > b { yes } else { no }
                    }
                    _ => return None,
                };
            }
            return bypass.then(|| Self {
                target: site.target,
                blocks: path.into(),
            });
        }
        None
    }
}

/// A selected path has a single successor before its return. Ordinary
/// expansion emits every block with the original terminator.
pub(super) fn block_order(
    body: &JitBody,
    path: Option<&[usize]>,
) -> impl Iterator<Item = (usize, Option<usize>)> {
    (0..path.map_or(body.blocks.len(), <[usize]>::len)).map(move |i| match path {
        Some(indices) => (indices[i], indices.get(i + 1).copied()),
        None => (i, None),
    })
}

/// A nested region inherits the outer recovery point even when its
/// own operations cannot miss.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Commit {
    InOrder,
    OnReturn,
    Forbidden,
}

struct Visit<'a> {
    // Only resolved callbacks need an edge absent from the original body.
    site: Cow<'a, DirectCall>,
    commit: Commit,
    bindings: Closures,
}

#[derive(Default)]
struct RegionEffects {
    // One choice per callback in emission order. The same body may
    // occur several times with different bindings in a single region.
    selections: Vec<DirectCall>,
    // Replay may omit a trap prefix. Such a region cannot become terminal.
    skipped: bool,
    has_loop: bool,
    // Conservative cost. A Unit store checks its index but emits no store.
    prefix: usize,
}

// Every nested edge costs at least its direct instruction. A cycle
// therefore exhausts the same growth budget as any other expansion.
// Walk pending bodies explicitly so compiler stack space is independent
// of the number of forwarding layers.
fn qualify(
    bodies: &[Option<JitBody>],
    plans: &[Plan],
    site: &DirectCall,
    bindings: Option<Closures>,
    budget: &mut usize,
    path: Option<&Path>,
) -> Option<RegionEffects> {
    let mut work = Qualification {
        bodies,
        plans,
        budget,
        path,
        pending: Vec::new(),
    };
    let root = Visit {
        site: Cow::Borrowed(site),
        commit: if bindings.is_some() {
            Commit::InOrder
        } else {
            Commit::OnReturn
        },
        bindings: bindings.unwrap_or_default(),
    };
    let mut effects = work.visit(&root, true)?;
    while let Some(visit) = work.pending.pop() {
        let nested = work.visit(&visit, false)?;
        if let Cow::Owned(site) = visit.site {
            effects.selections.push(site);
        }
        effects.has_loop |= nested.has_loop;
        effects.skipped |= nested.skipped;
    }
    if effects.prefix != 0 && effects.has_loop {
        return None;
    }
    Some(effects)
}

struct Qualification<'a, 'b> {
    bodies: &'a [Option<JitBody>],
    plans: &'b [Plan],
    budget: &'b mut usize,
    path: Option<&'b Path>,
    pending: Vec<Visit<'a>>,
}

impl Qualification<'_, '_> {
    fn visit(&mut self, visit: &Visit<'_>, outer: bool) -> Option<RegionEffects> {
        let site = visit.site.as_ref();
        let commit = visit.commit;
        let bindings = &visit.bindings;
        let start = self.pending.len();
        let budget = &mut *self.budget;
        let path = self.path;
        let body = self.bodies.get(site.target)?.as_ref()?;
        if body.refs.len().checked_add(body.outgoing_refs)? > REGION_VARIABLES
            || self.plans[site.target].exceeds_scalar_limit(site)
        {
            return None;
        }
        if site.args.roots != 0 && !site.args.deferred {
            return None;
        }
        let mut effects = RegionEffects::default();
        let mut returns = false;
        let order = path.and_then(|p| p.blocks(site));
        let mut writes = 0;
        for (index, _) in block_order(body, order) {
            let block = &body.blocks[index];
            // Splitting a straight-line sequence at a join copies no
            // transfer. Charge the block itself if all its operations
            // disappeared during staging. Only the first return can be
            // completely free, since it binds SSA results directly.
            match block.terminator {
                ScalarTerminator::Jump {
                    kind: JumpKind::Fallthrough,
                    ..
                } if !block.instructions.is_empty() => {}
                ScalarTerminator::Return { .. } if !returns => {}
                _ => *budget = budget.checked_sub(1)?,
            }
            // IDs track discovery order. A forward diamond can jump to an
            // earlier ID. Only JumpBack carries a poll among these jumps.
            let returning = match block.terminator {
                ScalarTerminator::Branch { .. } => false,
                // Every case is a verified forward edge, counted separately
                // because one Compact instruction can own many destinations.
                ScalarTerminator::Switch { ref cases, .. } => {
                    *budget = budget.checked_sub(cases.len())?;
                    false
                }
                // Rebase, unsigned guard, indexed read or extraction, then jump.
                // The original row count still bounds compilation of the image.
                ScalarTerminator::Select(_) => {
                    *budget = budget.checked_sub(12)?;
                    false
                }
                ScalarTerminator::Jump {
                    kind: JumpKind::Forward | JumpKind::Fallthrough,
                    ..
                } => false,
                ScalarTerminator::Jump {
                    kind: JumpKind::BackEdge(_),
                    ..
                } if !EXECUTION_CANCELLATION => {
                    effects.has_loop = true;
                    false
                }
                ScalarTerminator::ForLoop { .. } if !EXECUTION_CANCELLATION => {
                    // Count the fused arithmetic as well as the branch.
                    *budget = budget.checked_sub(1)?;
                    effects.has_loop = true;
                    false
                }
                ScalarTerminator::Return { .. } => {
                    // The entry already paid for the first copy of each store.
                    if returns {
                        *budget = budget.checked_sub(effects.prefix)?;
                    }
                    returns = true;
                    commit != Commit::Forbidden
                }
                // A complete terminal expansion must preserve an earlier
                // numeric failure even in a block ending with an explicit trap.
                ref end if end.traps() => {
                    if commit != Commit::InOrder {
                        effects.skipped |= !block.instructions.is_empty();
                        continue;
                    }
                    false
                }
                _ => return None,
            };
            *budget = budget.checked_sub(block.instructions.len())?;
            // Float remainder and scalar hashing use pure leaves with no Runtime access.
            // A selected path has no merge. Preserve all outstanding aliases
            // until it returns, including through a guarded branch.
            if order.is_none() {
                writes = effects.prefix;
            }
            for (position, op) in block.instructions.iter().enumerate() {
                // The complete graph already proved each non-call operation
                // can finish or trap in place. Only growth and argument binding
                // remain to be checked in nested bodies.
                if commit == Commit::InOrder {
                    let child = match op {
                        JitInstruction::Direct(child) => Cow::Borrowed(child.as_ref()),
                        JitInstruction::Dispatch(_) | JitInstruction::Call(_) => {
                            Cow::Owned(bindings.select(op)?)
                        }
                        _ => continue,
                    };
                    let callee = self.bodies.get(child.target)?.as_ref()?;
                    self.pending.push(Visit {
                        commit,
                        bindings: bindings.bind(
                            body,
                            &child,
                            callee,
                            &self.plans[child.target].summary,
                        )?,
                        site: child,
                    });
                    continue;
                }
                // In a replayable region a child or reservation can commit
                // only when every ancestor returns with no pending writes.
                let terminal = returning && position + 1 == block.instructions.len();
                match op {
                    JitInstruction::Constant { .. }
                    | JitInstruction::Copy { .. }
                    | JitInstruction::CopyRoot { .. }
                    | JitInstruction::ClearRoot { .. }
                    | JitInstruction::StageRoot { .. }
                    | JitInstruction::Numeric { .. }
                    // These operations read only carriers and immutable tags.
                    // A guard can still miss before committing this block.
                    | JitInstruction::Enum { .. }
                    | JitInstruction::Equal { text: false, .. } => continue,
                    JitInstruction::Field {
                        layout,
                        transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                        ..
                    } if layout.shape.stable() => continue,
                    JitInstruction::Field {
                        transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                        ..
                    }
                    | JitInstruction::Array {
                        transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                        ..
                    }
                    | JitInstruction::Primitive {
                        kind: InstalledOp::ReadScalar(..) | InstalledOp::ReadRoot(_),
                        ..
                    } => {
                        // Charge every pending write, even when its width differs.
                        *budget = budget.checked_sub(writes)?;
                        continue;
                    }
                    JitInstruction::Field {
                        transfer: Transfer::WriteRoot(_) | Transfer::WriteScalar(_),
                        ..
                    }
                    | JitInstruction::Array {
                        transfer: Transfer::WriteRoot(_) | Transfer::WriteScalar(_),
                        ..
                    }
                    | JitInstruction::Primitive {
                        kind: InstalledOp::Write(_),
                        ..
                    } if commit == Commit::OnReturn => {
                        if order.is_none() && !returning {
                            // Prefer the existing early commit. Otherwise only
                            // the full outer entry dominates all exits. No
                            // intermediate block may add a path-dependent write.
                            let deferred = effects.prefix != 0
                                || writes == 0
                                    && infallible_suffix(body, &block.terminator, budget).is_none();
                            if deferred {
                                if index != 0 || !outer || path.is_some() {
                                    return None;
                                }
                                effects.prefix += 1;
                            }
                        }
                        writes += 1;
                        continue;
                    }
                    // Calls and other readers could observe stale payloads.
                    // Keep them behind the existing commit boundary.
                    _ if writes != 0 => return None,
                    // A reserve miss recovers at the original outer call. After
                    // success, filling the object and returning cannot transfer.
                    JitInstruction::Allocate(_) if terminal => continue,
                    JitInstruction::Hash { .. }
                    | JitInstruction::Primitive {
                        kind: InstalledOp::Intrinsic(..),
                        ..
                    } => continue,
                    JitInstruction::Direct(child) if order.is_none() => {
                        self.pending.push(Visit {
                            site: Cow::Borrowed(child),
                            commit: if terminal { commit } else { Commit::Forbidden },
                            bindings: Closures::default(),
                        });
                    }
                    JitInstruction::Inline(child) if !EXECUTION_CANCELLATION => {
                        match &child.body {
                            InlineBody::Scalar { value, .. } => {
                                // The instruction itself already paid for one step.
                                let (steps, _) = value.computation()?;
                                *budget = budget.checked_sub(steps.len().saturating_sub(1))?;
                            }
                            InlineBody::Field {
                                transfer: Transfer::ReadScalar(_),
                                ..
                            } => {}
                            _ => return None,
                        }
                    }
                    _ => return None,
                }
            }
        }
        // The lowering suspends a parent at its first nested call.
        self.pending[start..].reverse();
        (returns && (order.is_none() || writes != 0)).then_some(effects)
    }
}

/// Every path beyond the commit must finish without a miss, poll or trap.
/// Visit actual outgoing edges, charging repeated joins to the same budget.
/// No proof depends on block numbering or assumes a particular branch.
fn infallible_suffix<'a>(
    body: &'a JitBody,
    from: &'a ScalarTerminator,
    budget: &mut usize,
) -> Option<()> {
    let mut work = vec![from];
    while let Some(end) = work.pop() {
        let successors = match *end {
            ScalarTerminator::Return { .. } => continue,
            ScalarTerminator::Jump {
                target,
                kind: JumpKind::Forward | JumpKind::Fallthrough,
            } => [Some(target), None],
            ScalarTerminator::Branch { yes, no, .. } => [Some(yes), Some(no)],
            _ => return None,
        };
        for target in successors.into_iter().flatten() {
            let block = body.blocks.get(target)?;
            *budget = budget.checked_sub(1 + block.instructions.len())?;
            for op in &block.instructions {
                match op {
                    JitInstruction::Constant { .. }
                    | JitInstruction::Copy { .. }
                    | JitInstruction::CopyRoot { .. }
                    | JitInstruction::ClearRoot { .. }
                    | JitInstruction::StageRoot { .. }
                    | JitInstruction::Equal { text: false, .. }
                    | JitInstruction::Enum {
                        operation: EnumOp::Construct { .. },
                        ..
                    } => {}
                    // Projected field stores commit without a miss.
                    // Variant and array accesses still need their guards.
                    JitInstruction::Field {
                        layout,
                        transfer: Transfer::WriteScalar(_) | Transfer::WriteRoot(_),
                        ..
                    } if matches!(
                        layout.shape,
                        FieldShape::Struct { mutable: true } | FieldShape::Cell
                    ) => {}
                    _ => return None,
                }
            }
            work.push(&block.terminator);
        }
    }
    Some(())
}
