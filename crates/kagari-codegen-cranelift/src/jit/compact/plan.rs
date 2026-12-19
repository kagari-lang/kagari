//! Declare CLIF targets and tables for the shared call schedule.
use super::{
    abi::{self, Target},
    check_cancel,
    column::Tables,
};
use cranelift_codegen::ir::Endianness;
use cranelift_module::Module;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{
        effects::Summary,
        graph::{Graph, Polls},
        physical::call::{Admission, Schedule},
    },
    diagnostic::BackendCompileError,
};
use kagari_exec::jit::{DirectCall, ScalarTerminator};

pub(super) struct Call(pub(super) Target, pub(super) Admission);

#[derive(Default)]
pub(super) struct Plan {
    pub(super) polls: Polls,
    pub(super) skip_egraph: bool,
    pub(super) direct_heap: bool,
    /// Only a linked current entry can receive a reservation callback.
    pub(super) may_reserve: bool,
    pub(super) installed: bool,
    pub(super) summary: Summary,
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

    pub(super) fn new(direct_heap: bool, polls: Polls) -> Self {
        Self {
            polls,
            direct_heap,
            ..Self::default()
        }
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
    for body in bodies.iter().flatten() {
        for block in &body.blocks {
            check_cancel(cancel)?;
            if let ScalarTerminator::Select(select) = &block.terminator {
                tables.define(module, select, cancel)?;
            }
        }
    }
    if !direct_heap {
        return Ok(Compilation {
            plans,
            tables,
            stack_order: Vec::new(),
        });
    }
    let schedule = Schedule::derive(graph, cancel)?;
    for (i, f) in schedule.functions.iter().enumerate() {
        check_cancel(cancel)?;
        if let Some(handoff) = f.handoff {
            let body = bodies[i].as_ref().expect("declared body");
            plans[i].core = Some(abi::declare_core(
                module, body, f.literals, handoff, cancel,
            )?);
        }
    }
    for (i, f) in schedule.functions.into_iter().enumerate() {
        check_cancel(cancel)?;
        plans[i].summary = f.summary;
        plans[i].installed = f.installed;
        for edge in f.calls {
            check_cancel(cancel)?;
            let target = plans[edge.target].core.expect("scheduled core");
            plans[i]
                .calls
                .push(((edge.pc, edge.target), Call(target, edge.admission)));
        }
    }
    Ok(Compilation {
        plans,
        tables,
        stack_order: schedule.order,
    })
}
