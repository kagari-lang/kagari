//! Pruned iterated dominance frontiers. Scan the instructions once for all
//! locals; reuse block marks instead of allocating a locals × blocks matrix.
use super::{Effort, Plan, Stop};
use crate::{
    function::{MirFunction, MirTy, dominance::BlockDominance},
    ids::{BlockId, LocalId},
    instruction::Instruction,
};

#[derive(Default)]
struct Sites {
    stores: Vec<BlockId>,
    exposed: Vec<BlockId>,
}

pub(super) fn place(
    function: &MirFunction,
    tree: &BlockDominance,
    effort: &mut Effort<'_, '_>,
) -> Result<Plan, Stop> {
    effort.charge(function.locals.len())?;
    let mut sites: Vec<_> = (0..function.locals.len())
        .map(|_| Sites::default())
        .collect();

    for &id in tree.rpo() {
        let block = &function.blocks[id.index()];
        effort.charge(1)?;
        for instruction in &block.instructions {
            effort.charge(1)?;
            match *instruction {
                Instruction::StoreLocal { local, .. } => {
                    let site = &mut sites[local.index()];
                    if site.stores.last() != Some(&id) {
                        site.stores.push(id);
                    }
                }
                Instruction::LoadLocal { local, .. } => {
                    let site = &mut sites[local.index()];
                    if site.stores.last() != Some(&id) && site.exposed.last() != Some(&id) {
                        site.exposed.push(id);
                    }
                }
                _ => {}
            }
        }
    }

    let mut plan = Plan::new(function, effort)?;
    let mut placement = None;
    for (index, site) in sites.into_iter().enumerate().skip(function.params.len()) {
        effort.charge(1)?;
        let local = LocalId::new(index);
        if site.stores.is_empty()
            || !matches!(function.local_type(local), Some(MirTy::Value(ty)) if !ty.is_never())
        {
            continue;
        }
        // Definite initialization means a single defining block dominates
        // every exposed use. A write-only home needs no parameters either.
        if site.stores.len() > 1 && !site.exposed.is_empty() {
            let placement = match &mut placement {
                Some(p) => p,
                None => placement.insert(Placement::new(tree, effort)?),
            };
            let joins = placement.joins(tree, local, site, effort)?;
            effort.charge(joins.len())?;
            if plan.aliases.len().saturating_add(joins.len()) > u32::MAX as usize {
                continue;
            }
            for id in joins {
                effort.charge(1)?;
                plan.add_parameter(id, local, function.locals[index].ty);
            }
        }
        plan.promoted[index] = true;
    }
    Ok(plan)
}

#[derive(Default, Clone)]
struct Marks {
    defined: Option<LocalId>,
    live: Option<LocalId>,
    placed: Option<LocalId>,
}

struct Placement {
    frontier: Vec<Vec<BlockId>>,
    marks: Vec<Marks>,
}

impl Placement {
    fn new(tree: &BlockDominance, effort: &mut Effort<'_, '_>) -> Result<Self, Stop> {
        let count = tree.rpo().len();
        effort.charge(2 * count)?;
        let mut frontier = vec![Vec::new(); count];
        for &join in tree.rpo().iter().skip(1) {
            effort.charge(1)?;
            let incoming = tree.predecessors(join);
            if incoming.len() < 2 {
                continue;
            }
            let parent = tree.idom(join).expect("reachable join");
            for &(mut runner, _) in incoming {
                effort.charge(1)?;
                while runner != parent {
                    effort.charge(1)?;
                    let targets = &mut frontier[runner.index()];
                    // Earlier arms already covered the shared suffix.
                    if targets.last() == Some(&join) {
                        break;
                    }
                    targets.push(join);
                    runner = tree
                        .idom(runner)
                        .expect("join parent dominates incoming source");
                }
            }
        }
        Ok(Self {
            frontier,
            marks: vec![Marks::default(); count],
        })
    }

    fn joins(
        &mut self,
        tree: &BlockDominance,
        local: LocalId,
        site: Sites,
        effort: &mut Effort<'_, '_>,
    ) -> Result<Vec<BlockId>, Stop> {
        let mut definitions = site.stores;
        for id in &definitions {
            effort.charge(1)?;
            self.marks[id.index()].defined = Some(local);
        }
        // A load before the first store needs the incoming value even when
        // that same block also kills liveness from a successor.
        let mut pending = site.exposed;
        while let Some(id) = pending.pop() {
            effort.charge(1)?;
            if self.marks[id.index()].live.replace(local) == Some(local) {
                continue;
            }
            for &(source, _) in tree.predecessors(id) {
                effort.charge(1)?;
                if self.marks[source.index()].defined != Some(local) {
                    pending.push(source);
                }
            }
        }
        let mut joins = Vec::new();
        while let Some(id) = definitions.pop() {
            effort.charge(1)?;
            for &join in &self.frontier[id.index()] {
                effort.charge(1)?;
                let marks = &mut self.marks[join.index()];
                if marks.live == Some(local) && marks.placed.replace(local) != Some(local) {
                    joins.push(join);
                    if marks.defined != Some(local) {
                        definitions.push(join);
                    }
                }
            }
        }
        Ok(joins)
    }
}
