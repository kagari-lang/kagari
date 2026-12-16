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
use kagari_codegen::{compact::FrameExposure, diagnostic::BackendCompileError};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    ids::FunctionRef,
    jit::{
        Allocation, DirectCall, EnumOp, EnumPayload, FieldShape, Home, InlineBody, InlineCall,
        InstalledOp, JitBody, JitCapacity, JitInstruction, JitSlot, ScalarPrimitive,
        ScalarTerminator, Transfer,
    },
};
use std::{iter, mem, slice};

pub(super) const REGION_BUDGET: usize = 128;
pub(super) const MAX_LEVELS: usize = 3;

// Bound CLIF variables allocated for a private region or mirrored locals.
// A machine call needs neither an expanded region nor complete mirrors.
const REGION_VARIABLES: usize = 32;

#[derive(Clone, Copy)]
pub(super) enum Admission {
    /// The caller's final bound includes this terminal machine call.
    Reserved,
    Check(u64),
}

pub(super) enum Call {
    /// The entire region can only return or deliver a scalar trap.
    Scalar,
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
    pub(super) direct_heap: bool,
    pub(super) expansion: Expansion,
    pub(super) core: Option<Target>,
    /// Stable slots referenced by the general implementation, in table order.
    pub(super) imports: Vec<FunctionRef>,
    pub(super) calls: Vec<(Site, Call)>,
    /// Physical locals mirrored in SSA. Only the first `copies` entries
    /// may defer a loop copy until the next observable transfer.
    mirrors: Vec<u32>,
    copies: usize,
    first_reentry: usize,
    scalar_limit_exceeded: bool,
    literals: Option<u32>,
    local: FrameExposure,
    exposure: FrameExposure,
}

// Word PC within this caller, then the concrete target in the same image.
type Site = (usize, usize);

fn deferred_roots<'a>(
    op: &JitInstruction,
    before: &[JitInstruction],
    body: &'a JitBody,
) -> Option<&'a [u32]> {
    let args = match *op {
        JitInstruction::Primitive {
            kind: InstalledOp::NativeLeaf { .. },
            ..
        } => return None,
        JitInstruction::Primitive { args, .. }
        | JitInstruction::Enum {
            operation:
                EnumOp::Construct {
                    payload: EnumPayload::Root(args),
                    ..
                },
            ..
        } => args,
        JitInstruction::Allocate(ref plan) => plan.args,
        _ => return None,
    };
    // Arrays may read a local range directly. Only an outgoing
    // window may be suppressed and reconstructed on a miss.
    if usize::from(args.ref_base) < body.refs.len()
        || usize::from(args.roots) != before.len()
        || !JitInstruction::stages_roots::<{ Allocation::MAX_INPUTS }>(before, args)
    {
        return None;
    }
    Some(args.root_values(&body.ssa.operands))
}

/// Physical lowering can consume complete adjacent root copies.
/// The effect scan sees the original operations before this elision.
pub(super) fn instructions<'a>(
    mut ops: &'a [JitInstruction],
    body: &'a JitBody,
    direct_heap: bool,
) -> impl Iterator<Item = (&'a JitInstruction, &'a [u32])> {
    iter::from_fn(move || {
        let (op, tail) = ops.split_first()?;
        // A Runtime consumer needs the original moves, including
        // the payload of a candidate immediate enum.
        if !direct_heap {
            ops = tail;
            return Some((op, &[][..]));
        }
        let n = ops
            .iter()
            .take(Allocation::MAX_INPUTS)
            .take_while(|op| matches!(op, JitInstruction::StageRoot { .. }))
            .count();
        if n != 0
            && let Some(next) = ops.get(n)
            && let Some(inputs) = deferred_roots(next, &ops[..n], body)
        {
            ops = &ops[n + 1..];
            return Some((next, inputs));
        }
        ops = tail;
        Some((op, &[][..]))
    })
}

impl Plan {
    /// Both object and JIT emission use the target module's heap layout.
    pub(super) fn direct_heap(module: &impl Module) -> bool {
        let isa = module.isa();
        isa.pointer_bytes() == 8 && isa.endianness() == Endianness::Little
    }

    pub(super) fn general(&mut self) -> Self {
        Self {
            imports: mem::take(&mut self.imports),
            ..Self::new(self.direct_heap)
        }
    }

    pub(super) fn new(direct_heap: bool) -> Self {
        Self {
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
        self.local = FrameExposure::for_layout(body);
        // Qualification can visit the same callee through many callers
        // and nested paths. Reference definitions reuse their root homes.
        if self.direct_heap && !EXECUTION_CANCELLATION && body.ssa.homes.len() > REGION_VARIABLES {
            let mut scalars = 0;
            for home in &body.ssa.homes {
                check_cancel(cancel)?;
                if matches!(home, Home::Scalar(_)) {
                    scalars += 1;
                    if scalars > REGION_VARIABLES {
                        self.scalar_limit_exceeded = true;
                        break;
                    }
                }
            }
        }
        self.first_reentry = body.blocks.len();
        for (index, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            // Before the first possible re-entry, keep all copies eager.
            // No later block can deliver an unmaterialized root there.
            let lowest = match block.terminator {
                ScalarTerminator::Jump { target, .. } => target,
                ScalarTerminator::Branch { yes, no, .. } => yes.min(no),
                ScalarTerminator::ForLoop { back, exit, .. } => back.min(exit),
                // Conservatively include the entire body for a jump table.
                ScalarTerminator::Switch { .. } => 0,
                ScalarTerminator::Select(ref select) => {
                    tables.define(module, select, cancel)?;
                    select.target.min(select.default)
                }
                ScalarTerminator::Return { .. } | ScalarTerminator::Trap { .. } => usize::MAX,
            };
            if lowest <= index {
                self.first_reentry = self.first_reentry.min(lowest);
            }
            self.local.terminator(&block.terminator);
            let latch = abi::is_latch(&block.terminator);
            for op in &block.instructions {
                check_cancel(cancel)?;
                // Direct edges contribute their selected implementation's
                // effects below. Dispatch always has a Runtime miss.
                if !matches!(op, JitInstruction::Direct(_)) {
                    self.local.instruction(op);
                }
                match op {
                    JitInstruction::CopyRoot { dst, .. } if latch && !EXECUTION_CANCELLATION => {
                        self.mirror(body, *dst);
                    }
                    // All verified literal indices in this body use one table.
                    JitInstruction::Literal { owner, .. } => self.literals = Some(*owner),
                    _ => {}
                }
            }
        }
        self.exposure = self.local;
        self.copies = self.mirrors.len();
        Ok(())
    }

    fn mirror(&mut self, body: &JitBody, id: u32) {
        if self.mirrors.len() < REGION_VARIABLES
            && let Some(&Home::Root(home)) = body.ssa.homes.get(id as usize)
            && !self.mirrors.contains(&u32::from(home))
        {
            self.mirrors.push(home.into());
        }
    }

    // Keep a complete bounded bank for machine callees and acyclic
    // entries. Loop callers prioritize carried copies, then arguments.
    // Physical slot numbers do not affect the bound.
    pub(super) fn mirror_roots(&self, body: &JitBody, mirror: impl FnMut(u32)) {
        let whole = self.core.is_some() || self.first_reentry == body.blocks.len();
        if whole && body.refs.len() <= REGION_VARIABLES {
            (0..body.refs.len() as u32).for_each(mirror);
        } else {
            self.mirrors.iter().copied().for_each(mirror);
        }
    }

    pub(super) fn delayed_copies(&self, index: usize) -> &[u32] {
        if index < self.first_reentry {
            &[]
        } else {
            &self.mirrors[..self.copies]
        }
    }

    pub(super) fn route(&self, site: &DirectCall) -> Option<&Call> {
        let index = self
            .calls
            .binary_search_by_key(&(site.pc, site.target), |(key, _)| *key)
            .ok()?;
        Some(&self.calls[index].1)
    }

    pub(super) fn can_suspend(&self) -> bool {
        self.calls
            .iter()
            .any(|(_, call)| matches!(call, Call::Machine(target, ..) if target.framed()))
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

pub(super) fn prepare(
    module: &mut impl Module,
    bodies: &[Option<JitBody>],
    cancel: &CancellationToken,
) -> Result<(Vec<Plan>, Tables), BackendCompileError> {
    let mut tables = Tables::default();
    let direct_heap = Plan::direct_heap(module);
    let mut plans: Vec<_> = (0..bodies.len()).map(|_| Plan::new(direct_heap)).collect();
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
        return Ok((plans, tables));
    }
    // Resolve complete expansions first. A surviving call may have to
    // publish even if the child itself needs no frame. Its declaration
    // can depend on a later body, including across a recursive cycle.
    let mut pending = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        check_cancel(cancel)?;
        let Some(body) = body else { continue };
        let calls = select_expansions(i, body, bodies, &mut plans, cancel)?;
        pending.push((i, body, calls));
    }
    for (i, body, calls) in pending {
        check_cancel(cancel)?;
        link_calls(module, i, body, calls, bodies, &mut plans, cancel)?;
    }
    Ok((plans, tables))
}

struct Pending<'a> {
    remaining: usize,
    surviving: Vec<(&'a DirectCall, bool)>,
}

/// Choose complete regions using local facts, independent of declaration order.
fn select_expansions<'a>(
    i: usize,
    body: &'a JitBody,
    bodies: &[Option<JitBody>],
    plans: &mut [Plan],
    cancel: &CancellationToken,
) -> Result<Pending<'a>, BackendCompileError> {
    let mut remaining = REGION_BUDGET;
    let mut surviving = Vec::new();
    let ops = body
        .blocks
        .iter()
        .enumerate()
        .flat_map(|(i, b)| b.instructions.iter().map(move |op| (i, op)));
    for (index, op) in ops {
        check_cancel(cancel)?;
        let (sites, dynamic) = match op {
            JitInstruction::Direct(site) => (slice::from_ref(site.as_ref()), false),
            JitInstruction::Dispatch(group) => (group.as_ref(), true),
            _ => continue,
        };
        for site in sites {
            if !EXECUTION_CANCELLATION
                && let Some(slot) = site.slot
                && site.args.roots == 0
                && !matches!(site.result, JitSlot::Root(_))
            {
                plans[i].imports.push(slot);
            }
            // Untagged arms use the original call. A proven Direct
            // constructor needs no tag, even when it has captures.
            if dynamic && site.captures.is_none_or(|c| c.dispatch_tag == 0) {
                continue;
            }
            if !matches!(bodies.get(site.target), Some(Some(_))) {
                plans[i].exposure = FrameExposure::DuringCall;
                continue;
            }
            // Charge only growth. A full expansion replaces one operation.
            // Neither a rejected candidate nor a shrinking one can fund
            // a larger expansion at another site.
            let mut budget = remaining + 1;
            // Runtime grants no private machine credit with cancellation.
            // An expansion takes no machine credit and would skip its poll.
            if !EXECUTION_CANCELLATION
                && let Some(effects) =
                    qualify(bodies, plans, site, MAX_LEVELS, true, &mut budget, None)
            {
                remaining = remaining.min(budget);
                let plan = &mut plans[i];
                if effects.has_loop {
                    plan.expansion = Expansion::Loop;
                } else if plan.expansion == Expansion::None {
                    plan.expansion = Expansion::Acyclic;
                }
                let route = if effects.scalar && !dynamic {
                    Call::Scalar
                } else {
                    plan.exposure = FrameExposure::DuringCall;
                    Call::Expand {
                        defer_entry: effects.prefix != 0,
                    }
                };
                plan.calls.push(((site.pc, site.target), route));
            } else {
                plans[i].exposure = FrameExposure::DuringCall;
                surviving.push((site, dynamic));
            }
            // Preserve an argument across the call guard, including
            // partial expansions selected after this pass.
            if index >= plans[i].first_reentry {
                for &src in site.deferred_roots(&body.ssa.operands) {
                    plans[i].mirror(body, src);
                }
            }
        }
    }
    plans[i].imports.sort_unstable_by_key(|s| s.index());
    plans[i].imports.dedup();
    Ok(Pending {
        remaining,
        surviving,
    })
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
    } = pending;
    // Keep the public result pointer out of an expanded loop.
    // Earlier callers may still import a target fully expanded in this image.
    let export =
        body.inherited && !EXECUTION_CANCELLATION && plans[i].exposure == FrameExposure::Never;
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
            exposure => {
                // With cancellation enabled, zero machine credit makes
                // the original call own the poll even for a scalar leaf.
                let demand = match exposure {
                    FrameExposure::Never => JitCapacity::demand(0, 1, [0, 0]),
                    FrameExposure::DuringCall => JitCapacity::demand(1, 1, site.ends),
                };
                let Some(need) = demand else { continue };
                Admission::Check(need)
            }
        };
        if !dynamic && !EXECUTION_CANCELLATION {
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
            && let Some(effects) = qualify(
                bodies,
                plans,
                site,
                MAX_LEVELS,
                true,
                &mut budget,
                Some(&path),
            )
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
                Some(ScalarTerminator::Jump { target, poll: Some(_) }) if *target == head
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
                    ScalarTerminator::Jump { target, poll: None } => target,
                    ScalarTerminator::Branch { yes, no, .. } => {
                        // The selected path has no outgoing call. Prefer a
                        // continuation over an empty return, then check the
                        // complete path with the same budget and alias proof.
                        let mut priority = |id: usize| {
                            let block = blocks.get(id)?;
                            if matches!(block.terminator, ScalarTerminator::Trap { .. }) {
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

struct RegionEffects {
    scalar: bool,
    has_loop: bool,
    // Conservative cost. A Unit store checks its index but emits no store.
    prefix: usize,
}

fn qualify(
    bodies: &[Option<JitBody>],
    plans: &[Plan],
    site: &DirectCall,
    levels: usize,
    can_commit: bool,
    budget: &mut usize,
    path: Option<&Path>,
) -> Option<RegionEffects> {
    let body = bodies.get(site.target)?.as_ref()?;
    // Each expansion declares one variable per scalar definition.
    // Scalar arguments already name the caller's evaluated definitions.
    if levels == 0
        || usize::from(site.extents[0]) > REGION_VARIABLES
        || plans[site.target].scalar_limit_exceeded
    {
        return None;
    }
    if site.args.roots != 0 && !site.deferred {
        return None;
    }
    let mut effects = RegionEffects {
        scalar: plans[site.target].local == FrameExposure::Never
            && path.is_none()
            && site.captures.is_none(),
        has_loop: false,
        prefix: 0,
    };
    let mut returns = false;
    let order = path.and_then(|p| p.blocks(site));
    let mut writes = 0;
    for (index, _) in block_order(body, order) {
        let block = &body.blocks[index];
        // The first return binds SSA results directly. Additional
        // returning edges still require their own transfer.
        if returns || !matches!(block.terminator, ScalarTerminator::Return { .. }) {
            *budget = budget.checked_sub(1)?;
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
            ScalarTerminator::Jump { poll, .. } if poll.is_none() || !EXECUTION_CANCELLATION => {
                effects.has_loop |= poll.is_some();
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
                can_commit
            }
            // A complete scalar expansion must preserve an earlier
            // numeric failure even in a block ending with an explicit trap.
            ScalarTerminator::Trap { .. } if effects.scalar => false,
            ScalarTerminator::Trap { .. } => continue,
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
            // A child or reservation can commit only when every expanded
            // ancestor returns immediately with no pending writes.
            let terminal = returning && position + 1 == block.instructions.len();
            match op {
                JitInstruction::Constant { .. }
                | JitInstruction::Copy { .. }
                | JitInstruction::CopyRoot { .. }
                | JitInstruction::StageRoot { .. }
                | JitInstruction::Numeric { .. }
                // These operations read only carriers and immutable tags.
                // A guard can still miss before committing this block.
                | JitInstruction::Enum { .. }
                | JitInstruction::Equal { text: false, .. } => continue,
                JitInstruction::Field {
                    transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                    ..
                }
                | JitInstruction::Array {
                    transfer: Transfer::ReadRoot(_) | Transfer::ReadScalar(_),
                    ..
                }
                | JitInstruction::Primitive {
                    kind: InstalledOp::Scalar(ScalarPrimitive::Read(_), _) | InstalledOp::ReadRoot(_),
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
                } if can_commit => {
                    if order.is_none() && !returning {
                        // Prefer the existing early commit. Otherwise only
                        // the full outer entry dominates all exits. No
                        // intermediate block may add a path-dependent write.
                        let deferred = effects.prefix != 0
                            || writes == 0
                                && infallible_suffix(body, &block.terminator, budget).is_none();
                        if deferred {
                            if index != 0 || levels != MAX_LEVELS || path.is_some() {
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
                    kind: InstalledOp::Sqrt(..) | InstalledOp::Scalar(..),
                    ..
                } => continue,
                JitInstruction::Direct(child) if order.is_none() => {
                    let nested = qualify(bodies, plans, child, levels - 1, terminal, budget, path)?;
                    effects.has_loop |= nested.has_loop;
                    effects.scalar &= nested.scalar;
                }
                JitInstruction::Inline(child)
                    if !EXECUTION_CANCELLATION && usize::from(child.depth) < levels =>
                {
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
    if effects.prefix != 0 && effects.has_loop {
        return None;
    }
    (returns && (order.is_none() || writes != 0)).then_some(effects)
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
            ScalarTerminator::Jump { target, poll: None } => [Some(target), None],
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
                    | JitInstruction::StageRoot { .. }
                    | JitInstruction::Equal { text: false, .. }
                    | JitInstruction::Enum {
                        operation: EnumOp::Construct { .. },
                        ..
                    } => {}
                    // Exact scalar stores emit only a payload write. A root
                    // store, variant or array access can still take a miss.
                    JitInstruction::Field {
                        layout,
                        transfer: Transfer::WriteScalar(_),
                        ..
                    } if matches!(layout.shape, FieldShape::Struct | FieldShape::Cell) => {}
                    _ => return None,
                }
            }
            work.push(&block.terminator);
        }
    }
    Some(())
}
