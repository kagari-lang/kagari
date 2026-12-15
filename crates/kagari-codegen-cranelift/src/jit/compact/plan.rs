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
    heap::ArrayKind,
    jit::{
        Allocation, DirectArgs, DirectCall, EnumOp, FieldShape, InlineArgs, InlineBody, InlineCall,
        InstalledOp, JitBody, JitCapacity, JitInstruction, JitSlot, ScalarPrimitive,
        ScalarSnapshot, ScalarTerminator, Transfer,
    },
};
use std::{iter, slice};

pub(super) const REGION_BUDGET: usize = 128;
pub(super) const MAX_LEVELS: usize = 3;

// Bound CLIF variables allocated for a private region or mirrored locals.
// A machine call needs neither an expanded region nor complete mirrors.
const ROOT_VARIABLES: usize = 32;

pub(super) enum Call {
    Expand { need: u64, defer_entry: bool },
    Machine(Target, u64, Option<Box<PartialExpansion>>),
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
    pub(super) expansion: Expansion,
    pub(super) core: Option<Target>,
    pub(super) calls: Vec<(Site, Call)>,
    /// Physical locals mirrored in SSA. Only the first `copies` entries
    /// may defer a loop copy until the next observable transfer.
    mirrors: Vec<u32>,
    copies: usize,
    first_reentry: usize,
    literals: Option<u32>,
    exposure: FrameExposure,
}

// Word PC within this caller, then the concrete target in the same image.
type Site = (usize, usize);

#[derive(Default)]
pub(super) struct Inputs {
    pub(super) refs: u8,
    len: u8,
    slots: [u32; Allocation::MAX_INPUTS],
}

impl Inputs {
    fn for_op(op: &JitInstruction, before: &[JitInstruction], locals: usize) -> Option<Self> {
        let (bases, counts) = match *op {
            JitInstruction::Primitive {
                kind,
                receiver,
                scalar_base,
                ..
            } => {
                let counts = match kind {
                    InstalledOp::NativeLeaf { .. } => return None,
                    InstalledOp::Sqrt(..) => [0, 1],
                    InstalledOp::Scalar(
                        ScalarPrimitive::ArrayLength | ScalarPrimitive::StringLength,
                        _,
                    ) => [1, 0],
                    InstalledOp::Scalar(ScalarPrimitive::Read(_), _) | InstalledOp::ReadRoot(_) => {
                        [1, 1]
                    }
                    InstalledOp::Write(ArrayKind::Ref) => [2, 1],
                    InstalledOp::Write(_) => [1, 2],
                };
                ([receiver, scalar_base], counts)
            }
            JitInstruction::Allocate(ref plan) => (plan.bases, plan.counts.map(usize::from)),
            JitInstruction::Enum {
                operation: EnumOp::Construct { payload, .. },
                ..
            } => match payload {
                JitSlot::Root(slot) => ([slot, 0], [1, 0]),
                JitSlot::Scalar(slot) => ([0, slot], [0, 1]),
                JitSlot::Empty => return None,
            },
            _ => return None,
        };
        // Arrays may read a local range directly. Only an outgoing
        // window may be suppressed and reconstructed on a miss.
        if counts[0] != 0 && (bases[0] as usize) < locals {
            return None;
        }
        if counts[0] + counts[1] != before.len() {
            return None;
        }
        let mut slots = [0; Allocation::MAX_INPUTS];
        let sources = JitInstruction::copied_inputs(before, bases, counts, &mut slots)?;
        if sources[..counts[0]]
            .iter()
            .any(|&src| src as usize >= locals)
        {
            return None;
        }
        Some(Self {
            refs: counts[0] as u8,
            len: sources.len() as u8,
            slots,
        })
    }

    pub(super) fn sources(&self) -> &[u32] {
        &self.slots[..usize::from(self.len)]
    }

    pub(super) fn root(&self, base: u32, i: u8) -> u32 {
        self.sources()
            .get(usize::from(i))
            .copied()
            .unwrap_or(base + u32::from(i))
    }
}

/// Physical lowering can consume complete adjacent argument runs.
/// The effect scan sees the original operations before this elision.
pub(super) fn instructions(
    mut ops: &[JitInstruction],
    locals: usize,
) -> impl Iterator<Item = (&JitInstruction, Inputs)> {
    iter::from_fn(move || {
        let (op, tail) = ops.split_first()?;
        let n = ops
            .iter()
            .take(Allocation::MAX_INPUTS)
            .take_while(|op| {
                matches!(
                    op,
                    JitInstruction::CopyRoot { .. } | JitInstruction::StageBank { .. }
                )
            })
            .count();
        if n != 0
            && let Some(next) = ops.get(n)
            && let Some(inputs) = Inputs::for_op(next, &ops[..n], locals)
        {
            ops = &ops[n + 1..];
            return Some((next, inputs));
        }
        ops = tail;
        Some((op, Inputs::default()))
    })
}

impl Plan {
    fn scan(
        &mut self,
        module: &mut impl Module,
        body: &JitBody,
        tables: &mut Tables,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        self.exposure = FrameExposure::for_layout(body);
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
            self.exposure.terminator(&block.terminator);
            let latch = abi::is_latch(&block.terminator);
            for op in &block.instructions {
                check_cancel(cancel)?;
                self.exposure.instruction(op);
                match op {
                    JitInstruction::CopyRoot { dst, .. }
                        if latch
                            && !EXECUTION_CANCELLATION
                            && (*dst as usize) < body.local_refs =>
                    {
                        self.mirror(*dst);
                    }
                    // All verified literal indices in this body use one table.
                    JitInstruction::Literal { owner, .. } => self.literals = Some(*owner),
                    _ => {}
                }
            }
        }
        self.copies = self.mirrors.len();
        Ok(())
    }

    fn mirror(&mut self, slot: u32) {
        if self.mirrors.len() < ROOT_VARIABLES && !self.mirrors.contains(&slot) {
            self.mirrors.push(slot);
        }
    }

    // Keep a complete bounded bank for machine callees and acyclic
    // entries. Loop callers prioritize carried copies, then arguments.
    // Physical slot numbers do not affect the bound.
    pub(super) fn mirror_roots(&self, body: &JitBody, mirror: impl FnMut(u32)) {
        let whole = self.core.is_some() || self.first_reentry == body.blocks.len();
        if whole && body.local_refs <= ROOT_VARIABLES {
            (0..body.local_refs as u32).for_each(mirror);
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

    fn declare(
        &mut self,
        module: &mut impl Module,
        body: &JitBody,
    ) -> Result<Target, BackendCompileError> {
        if let Some(core) = self.core {
            return Ok(core);
        }
        let core = abi::declare_core(module, body, self.literals, self.exposure)?;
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
    let mut plans: Vec<_> = (0..bodies.len()).map(|_| Plan::default()).collect();
    let mut overflow = None;
    for (i, body) in bodies.iter().enumerate() {
        check_cancel(cancel)?;
        let Some(body) = body else { continue };
        if *overflow.get_or_insert(body.overflow) != body.overflow {
            return Err(internal_error("mixed integer policies in one JIT image"));
        }
        plans[i].scan(module, body, &mut tables, cancel)?;
    }
    if module.isa().pointer_bytes() != 8 || module.isa().endianness() != Endianness::Little {
        return Ok((plans, tables));
    }
    // A machine edge can target an earlier, later or recursive declaration.
    // Its entry obligations must be fixed before selecting any such edge.
    for (i, body) in bodies.iter().enumerate() {
        check_cancel(cancel)?;
        let Some(body) = body else { continue };
        let mut remaining = REGION_BUDGET;
        let mut chains = Vec::new();
        let mut branches = Vec::new();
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
                // Untagged arms use the original call. A proven Direct
                // constructor needs no tag, even when it has captures.
                if dynamic && site.captures.is_none_or(|c| c.dispatch_tag == 0) {
                    continue;
                }
                let Some(Some(child)) = bodies.get(site.target) else {
                    continue;
                };
                // Pending children still need the full fixed publication stage.
                if usize::from(site.extents[1]) > DirectCall::SCALAR_STAGE {
                    continue;
                }
                // Reject the whole candidate without spending any of the
                // caller's remaining budget, including on capacity overflow.
                let mut budget = remaining;
                // Runtime grants no private machine credit with cancellation.
                // An expansion takes no machine credit and would skip its poll.
                let route = if !EXECUTION_CANCELLATION
                    && let Some(demand) =
                        qualify(bodies, body, site, MAX_LEVELS, true, &mut budget, None)
                    && let Some(need) = JitCapacity::demand(demand.depth, 0, demand.banks)
                {
                    remaining = budget;
                    // Keep the public result pointer out of an expanded loop.
                    if demand.has_loop {
                        plans[i].declare(module, body)?;
                        plans[i].expansion = Expansion::Loop;
                    } else if plans[i].expansion == Expansion::None {
                        plans[i].expansion = Expansion::Acyclic;
                    }
                    Call::Expand {
                        need,
                        defer_entry: demand.prefix != 0,
                    }
                } else if let Some(need) = JitCapacity::demand(1, 1, site.ends) {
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
                    Call::Machine(plans[site.target].declare(module, child)?, need, None)
                } else {
                    continue;
                };
                // Preserve an argument across the call guard, including
                // partial expansions selected after this pass.
                if index >= plans[i].first_reentry {
                    for &src in site.bank_sources().iter().take(usize::from(site.params[0])) {
                        if (src as usize) < body.local_refs {
                            plans[i].mirror(src);
                        }
                    }
                }
                plans[i].calls.push(((site.pc, site.target), route));
            }
        }
        // Complete expansions keep priority. A failed partial expansion
        // enters its existing machine edge before any effect can commit.
        for (index, site) in chains.into_iter().chain(branches) {
            check_cancel(cancel)?;
            let mut budget = remaining;
            let plan = &mut plans[i];
            if let Some(path) = Path::choose(bodies, site, budget)
                && let Some(demand) = qualify(
                    bodies,
                    body,
                    site,
                    MAX_LEVELS,
                    true,
                    &mut budget,
                    Some(&path),
                )
                && !demand.has_loop
                && let Some(need) = JitCapacity::demand(demand.depth, 0, demand.banks)
            {
                remaining = budget;
                if plan.expansion == Expansion::None {
                    plan.expansion = Expansion::Acyclic;
                }
                let Call::Machine(_, _, partial) = &mut plan.calls[index].1 else {
                    unreachable!()
                };
                *partial = Some(Box::new(PartialExpansion { need, path }));
            }
        }
        let calls = &mut plans[i].calls;
        calls.sort_unstable_by_key(|(key, _)| *key);
        if calls.windows(2).any(|w| w[0].0 == w[1].0) {
            return Err(internal_error(
                "duplicate Compact JIT call target at one PC",
            ));
        }
    }
    Ok((plans, tables))
}

/// Relative to this caller's two outgoing bank bases, including any
/// deeper calls already flattened into the verified computation.
pub(super) fn inline_ends(site: &InlineCall) -> [u32; 2] {
    let refs = match &site.args {
        InlineArgs::Snapshot { .. } => 0,
        InlineArgs::Banks(args) => args.refs,
    };
    [refs.into(), site.slots.into()]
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

/// Extra logical capacity needed to bypass a chain of calls. On any
/// miss the caller still owns the unmodified machine route.
pub(super) struct PartialExpansion {
    pub(super) need: u64,
    pub(super) path: Path,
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

struct Demand {
    has_loop: bool,
    // Conservative cost. A Unit store checks its index but emits no store.
    prefix: usize,
    depth: u32,
    banks: [u32; 2],
}

/// Expanded bodies own their locals, but have no physical argument stage.
fn local_inputs(body: &JitBody, inputs: ScalarSnapshot, count: u16) -> bool {
    (0..count).all(|i| {
        body.arguments
            .as_deref()
            .and_then(|args| args.local(inputs.first as usize + usize::from(i)))
            .is_some()
    })
}

fn qualify(
    bodies: &[Option<JitBody>],
    caller: &JitBody,
    site: &DirectCall,
    levels: usize,
    can_commit: bool,
    budget: &mut usize,
    path: Option<&Path>,
) -> Option<Demand> {
    if levels == 0
        || usize::from(site.extents[0]) > ROOT_VARIABLES
        || usize::from(site.extents[1]) > DirectCall::SCALAR_STAGE
    {
        return None;
    }
    let available = match &site.args {
        DirectArgs::Snapshot(inputs) => local_inputs(caller, *inputs, site.params[1]),
        DirectArgs::Banks(sources) => {
            usize::from(site.params[0]) + usize::from(site.params[1]) == sources.len()
        }
    };
    if !available {
        return None;
    }
    let body = bodies.get(site.target)?.as_ref()?;
    let mut demand = Demand {
        has_loop: false,
        prefix: 0,
        depth: 1,
        banks: site.ends,
    };
    let mut returns = false;
    let order = path.and_then(|p| p.blocks(site));
    let mut writes = 0;
    for (index, _) in block_order(body, order) {
        let block = &body.blocks[index];
        *budget = budget.checked_sub(1)?;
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
                demand.has_loop |= poll.is_some();
                false
            }
            ScalarTerminator::ForLoop { .. } if !EXECUTION_CANCELLATION => {
                // Count the fused arithmetic as well as the branch.
                *budget = budget.checked_sub(1)?;
                demand.has_loop = true;
                false
            }
            ScalarTerminator::Return { .. } => {
                // The entry already paid for the first copy of each store.
                if returns {
                    *budget = budget.checked_sub(demand.prefix)?;
                }
                returns = true;
                can_commit
            }
            // No predecessor can commit. Leave the entire failing block,
            // including any effects before the trap, to the original call.
            ScalarTerminator::Trap { .. } => continue,
            _ => return None,
        };
        *budget = budget.checked_sub(block.instructions.len())?;
        // Float remainder and scalar hashing use pure leaves with no Runtime access.
        // A selected path has no merge. Preserve all outstanding aliases
        // until it returns, including through a guarded branch.
        if order.is_none() {
            writes = demand.prefix;
        }
        for (position, op) in block.instructions.iter().enumerate() {
            // A child or reservation can commit only when every expanded
            // ancestor returns immediately with no pending writes.
            let terminal = returning && position + 1 == block.instructions.len();
            let nested = match op {
                JitInstruction::Constant { .. }
                | JitInstruction::Copy { .. }
                | JitInstruction::CopyRoot { .. }
                | JitInstruction::Numeric { .. }
                | JitInstruction::StageBank { .. }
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
                        let deferred = demand.prefix != 0
                            || writes == 0
                                && infallible_suffix(body, &block.terminator, budget).is_none();
                        if deferred {
                            if index != 0 || levels != MAX_LEVELS || path.is_some() {
                                return None;
                            }
                            demand.prefix += 1;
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
                    qualify(bodies, body, child, levels - 1, terminal, budget, path)?
                }
                JitInstruction::Inline(child)
                    if !EXECUTION_CANCELLATION && usize::from(child.depth) < levels =>
                {
                    if let InlineArgs::Snapshot { inputs, count } = child.args
                        && !local_inputs(body, inputs, count)
                    {
                        return None;
                    }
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
                    Demand {
                        has_loop: false,
                        prefix: 0,
                        depth: child.depth.into(),
                        banks: inline_ends(child),
                    }
                }
                _ => return None,
            };
            demand.has_loop |= nested.has_loop;
            demand.depth = demand.depth.max(nested.depth + 1);
            for (n, end) in demand.banks.iter_mut().enumerate() {
                *end = (*end).max(site.consumed[n].checked_add(nested.banks[n])?);
            }
        }
    }
    if demand.prefix != 0 && demand.has_loop {
        return None;
    }
    (returns && (order.is_none() || writes != 0)).then_some(demand)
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
                    | JitInstruction::StageBank { .. }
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
