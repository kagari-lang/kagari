//! Declare CLIF targets and tables for the shared call schedule.
use super::{
    abi::{self, Target},
    check_cancel,
    column::Tables,
};
use crate::internal_error;
use cranelift_codegen::ir::Endianness;
use cranelift_module::{DataId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{
        graph::Graph,
        guards::Guards,
        physical::call::{Admission, Schedule},
    },
    diagnostic::BackendCompileError,
};
use kagari_exec::jit::{
    Assumption, BlockParams, DirectCall, JitBody, JitInstruction, JitTargets, ScalarTerminator,
    proof::{self, Outcome},
};
#[cfg(feature = "jit-dump")]
use kagari_exec::jit::{diagnostics::DirectDecision, working::WorkingSet};
#[cfg(feature = "jit-dump")]
use std::collections::HashMap;
use std::{
    collections::{BTreeSet, HashSet},
    sync::Arc,
};

pub(super) struct Call(pub(super) Target, pub(super) Admission);

pub(super) struct Plan {
    /// Machine reachability, including transitive private calls.
    pub(super) emit: bool,
    /// Emit a current C entry. A rejected root may still need a private core.
    pub(super) public: bool,
    pub(super) general_only: bool,
    pub(super) assumptions: Box<[Assumption]>,
    pub(super) has_polls: bool,
    pub(super) folded_switches: BTreeSet<usize>,
    pub(super) skip_egraph: bool,
    pub(super) direct_heap: bool,
    /// Only JIT entries can borrow a live binding directory.
    pub(super) may_bind: bool,
    /// Only a linked current entry can receive a reservation callback.
    pub(super) may_reserve: bool,
    pub(super) installed: bool,
    pub(super) guards: Arc<Guards>,
    pub(super) core: Option<Target>,
    pub(super) calls: Vec<(Site, Call)>,
}

// Word PC within this caller, then the concrete target in the same image.
type Site = (usize, usize);

impl Plan {
    /// Both object and JIT emission use the target module's heap layout.
    pub(super) fn direct_heap(module: &impl Module) -> bool {
        let isa = module.isa();
        isa.pointer_bytes() == 8 && isa.endianness() == Endianness::Little
    }

    pub(super) fn new(direct_heap: bool, has_polls: bool, guards: Arc<Guards>) -> Self {
        Self {
            emit: true,
            public: true,
            general_only: false,
            assumptions: Box::default(),
            has_polls,
            direct_heap,
            guards,
            folded_switches: BTreeSet::new(),
            skip_egraph: false,
            may_reserve: false,
            may_bind: false,
            installed: false,
            core: None,
            calls: Vec::new(),
        }
    }

    pub(super) fn route(&self, site: &DirectCall) -> Option<&Call> {
        let index = self
            .calls
            .binary_search_by_key(&(site.pc, site.target), |(key, _)| *key)
            .ok()?;
        Some(&self.calls[index].1)
    }

    /// A partial expansion retains one direct call at this PC, never a
    /// multi-target dispatch. Its prefix uses the same admission as that
    /// call. Without a private route there is no machine edge to admit.
    pub(super) fn prefix_route(&self, pc: usize) -> Option<(usize, Target, Admission)> {
        let index = self
            .calls
            .binary_search_by_key(&pc, |((word, _), _)| *word)
            .ok()?;
        let ((_, child), Call(target, admission)) = &self.calls[index];
        Some((*child, *target, *admission))
    }

    /// Compare original direct sites with committed fragments and the final
    /// schedule. Never expose compilation-local scope keys as wire words.
    #[cfg(feature = "jit-dump")]
    pub(super) fn decisions(
        &self,
        input: &[Option<JitBody>],
        index: usize,
        body: &JitBody,
    ) -> Box<[DirectDecision]> {
        let original = input[index].as_ref().expect("compiled input");
        let work = &body.ssa.working;
        let mut expansions: HashMap<_, _> =
            work.scopes.iter().map(|s| (s.call, Some("full"))).collect();
        expansions.extend(work.fragments.iter().map(|f| (f.call, Some("partial"))));
        // Recursive copies can fall back at the same physical word. The
        // callback carries no scope key, so decline ambiguous attribution.
        for op in body.blocks.iter().flat_map(|b| &b.instructions) {
            if let JitInstruction::Direct(site) = op
                && work.scope(site.pc).is_some()
            {
                expansions.insert(WorkingSet::word(site.pc), None);
            }
        }
        original
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter_map(|op| {
                let JitInstruction::Direct(site) = op else {
                    return None;
                };
                let pc = site.pc;
                if site.captures.is_some() {
                    return None;
                }
                let expansion = expansions.get(&pc).copied().unwrap_or(Some("none"))?;
                let route = match self.route(site) {
                    Some(Call(_, Admission::Reserved)) => "reserved",
                    Some(Call(_, Admission::Check)) => "checked",
                    None if expansion == "full" => "eliminated",
                    None => "no-local-route",
                };
                Some(DirectDecision {
                    pc,
                    target: input
                        .get(site.target)
                        .map(|_| JitBody::runtime_origin(input, site.target)),
                    expansion,
                    route,
                })
            })
            .collect()
    }

    /// Both the public adapter and the exported leaf use this same core.
    /// A private edge imports the linked child's stack, root and effect
    /// decisions. Its evidence stays in this image even after rebinding.
    fn evidence(
        private: impl Iterator<Item = usize>,
        absorbed: impl Iterator<Item = usize>,
        cancel: &CancellationToken,
    ) -> Result<Box<[Assumption]>, BackendCompileError> {
        let mut inputs = BTreeSet::new();
        let checked = |target| {
            u32::try_from(target)
                .map_err(|_| internal_error("JIT dependency exceeds body index range"))
        };
        for target in absorbed {
            check_cancel(cancel)?;
            inputs.insert(Assumption::Binding(checked(target)?));
        }
        for child in private {
            check_cancel(cancel)?;
            let child = checked(child)?;
            inputs.remove(&Assumption::Binding(child));
            inputs.insert(Assumption::Private(child));
        }
        Ok(inputs.into_iter().collect())
    }
}

#[derive(Default)]
pub(super) struct Compilation<'a> {
    pub(super) bodies: &'a [Option<JitBody>],
    pub(super) plans: Vec<Plan>,
    pub(super) tables: Tables,
    /// Dense by private FuncId, independent of sparse projection indices.
    pub(super) stack_table: Option<DataId>,
}

pub(super) fn prepare<'a>(
    module: &mut impl Module,
    graph: &'a Graph<'_>,
    targets: JitTargets,
    optimize: bool,
    cancel: &CancellationToken,
) -> Result<Option<Compilation<'a>>, BackendCompileError> {
    let target_end = targets.end();
    let bodies = graph.bodies();
    let mut tables = Tables::default();
    let direct_heap = Plan::direct_heap(module);
    let mut plans = Vec::with_capacity(bodies.len());
    for (i, body) in bodies.iter().enumerate() {
        check_cancel(cancel)?;
        let facts = graph.analysis(i);
        let guards = facts
            .filter(|_| direct_heap)
            .map(|f| Arc::clone(&f.guards))
            .unwrap_or_default();
        plans.push(Plan {
            emit: i < target_end && body.is_some(),
            public: i < target_end && body.is_some(),
            may_reserve: direct_heap,
            may_bind: direct_heap,
            skip_egraph: !optimize,
            ..Plan::new(direct_heap, facts.is_some_and(|f| f.has_polls), guards)
        });
    }
    let schedule = direct_heap
        .then(|| Schedule::derive(graph, cancel))
        .transpose()?;
    for (i, plan) in plans.iter_mut().enumerate() {
        check_cancel(cancel)?;
        let calls = schedule.iter().flat_map(|s| &s.functions[i].calls);
        plan.assumptions = Plan::evidence(calls.map(|e| e.target), graph.assumptions(i), cancel)?;
    }
    if !admit(&mut plans, targets, cancel)? {
        return Ok(None);
    }
    if let Some(schedule) = &schedule {
        mark_private(&mut plans, schedule, target_end, cancel)?;
    }
    let mut copies = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        check_cancel(cancel)?;
        if !plans[i].emit && !plans[i].general_only {
            continue;
        }
        let body = body.as_ref().expect("emitted body");
        let body = if plans[i].emit {
            body
        } else {
            graph.fallback(i).unwrap_or(body)
        };
        let facts = graph.analysis(i).expect("analyzed native body");
        for (id, block) in body.blocks.iter().enumerate() {
            check_cancel(cancel)?;
            let emit = plans[i].emit;
            let folded = &mut plans[i].folded_switches;
            if optimize
                && emit
                && matches!(block.terminator, ScalarTerminator::Switch { .. })
                && !folded.contains(&id)
            {
                switch_chain(body, &facts.dominance.predecessors, id, folded, cancel)?;
            }
            if let ScalarTerminator::Select(select) = &block.terminator {
                if body.ssa.working.scope(select.site.1).is_some() {
                    copies.push(select);
                } else {
                    tables.define(module, select, cancel)?;
                }
            }
        }
    }
    // Prefer the actual defining site, including a general-only owner.
    // Only a missing owner needs a scoped copy to supply the table.
    for copy in copies {
        check_cancel(cancel)?;
        tables.define(module, copy, cancel)?;
    }
    let Some(schedule) = schedule else {
        return Ok(Some(Compilation {
            bodies,
            plans,
            tables,
            stack_table: None,
        }));
    };
    for (i, f) in schedule.functions.iter().enumerate() {
        check_cancel(cancel)?;
        if !plans[i].emit {
            continue;
        }
        if let Some(handoff) = f.handoff {
            let body = bodies[i].as_ref().expect("declared body");
            plans[i].core = Some(abi::declare_core(
                module,
                body,
                handoff,
                f.effects.may_collect,
                cancel,
            )?);
        }
    }
    let mut stack_table = None;
    for (i, f) in schedule.functions.into_iter().enumerate() {
        check_cancel(cancel)?;
        if !plans[i].emit {
            continue;
        }
        plans[i].installed = f.installed;
        for edge in f.calls {
            check_cancel(cancel)?;
            if stack_table.is_none() && matches!(edge.admission, Admission::Check) {
                stack_table =
                    Some(module.declare_anonymous_data(false, false).map_err(|e| {
                        internal_error(format!("declare private stack table: {e}"))
                    })?);
            }
            let target = plans[edge.target].core.expect("scheduled core");
            plans[i]
                .calls
                .push(((edge.pc, edge.target), Call(target, edge.admission)));
        }
    }
    Ok(Some(Compilation {
        bodies,
        plans,
        tables,
        stack_table,
    }))
}

// Decide public eligibility before declaring any machine fragments. A
// larger parent budget can still admit the core of a rejected public root.
fn admit(
    plans: &mut [Plan],
    targets: JitTargets,
    cancel: &CancellationToken,
) -> Result<bool, BackendCompileError> {
    if targets == JitTargets::Exact {
        return Ok(true);
    }
    for root in 0..targets.end() {
        if !plans[root].public || plans[root].assumptions.is_empty() {
            continue;
        }
        let outcome = proof::walk(
            root,
            &plans[root].assumptions,
            |i| plans.get(i).map(|p| p.assumptions.as_ref()),
            |_| true,
            cancel,
        )?;
        match outcome {
            Outcome::Complete => continue,
            Outcome::OverBudget if targets == JitTargets::Worker => return Ok(false),
            Outcome::OverBudget => {
                plans[root].public = false;
                plans[root].general_only = true;
                plans[root].emit = false;
            }
            Outcome::MissingCore | Outcome::Rejected => {
                return Err(internal_error("incomplete scheduled proof"));
            }
        }
    }
    Ok(true)
}

// The schedule includes checked edges and recursive cycles. Mark on
// discovery so shared descendants enter the work list only once.
fn mark_private(
    plans: &mut [Plan],
    schedule: &Schedule,
    target_end: usize,
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    let mut pending = Vec::new();
    for (i, plan) in plans[..target_end].iter().enumerate() {
        check_cancel(cancel)?;
        if plan.public {
            pending.push(i);
        }
    }
    while let Some(i) = pending.pop() {
        check_cancel(cancel)?;
        for edge in &schedule.functions[i].calls {
            check_cancel(cancel)?;
            if !plans[edge.target].emit {
                plans[edge.target].emit = true;
                pending.push(edge.target);
            }
        }
    }
    Ok(())
}

// Only fold forward default chains. The original SSA edges still own
// their join arguments. No branch may enter a continuation independently,
// and moving a constant up must not bypass root initialization or effects.
fn switch_chain(
    body: &JitBody,
    predecessors: &[Vec<u32>],
    head: usize,
    folded: &mut BTreeSet<usize>,
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    let mut keys = HashSet::new();
    let mut from = head;
    while let ScalarTerminator::Switch {
        slot,
        cases,
        default,
    } = &body.blocks[from].terminator
    {
        let next = *default;
        if next <= from || predecessors[next] != [from as u32] {
            break;
        }
        let block = &body.blocks[next];
        let ScalarTerminator::Switch {
            slot: other,
            cases: more,
            ..
        } = &block.terminator
        else {
            break;
        };
        if slot != other || block.parameters != BlockParams::default() || block.staged_entry != 0 {
            break;
        }
        for op in &block.instructions {
            check_cancel(cancel)?;
            if !matches!(op, JitInstruction::Constant { .. }) {
                return Ok(());
            }
        }
        for target in block.terminator.successors() {
            check_cancel(cancel)?;
            if body.blocks[target].staged_entry != 0 {
                return Ok(());
            }
        }
        // Predecessors count blocks, not edges. A case can share the default.
        for &(key, target) in cases {
            check_cancel(cancel)?;
            if target == next {
                return Ok(());
            }
            if from == head {
                keys.insert(key);
            }
        }
        for &(key, _) in more {
            check_cancel(cancel)?;
            if !keys.insert(key) {
                return Ok(());
            }
        }
        folded.insert(next);
        from = next;
    }
    Ok(())
}
