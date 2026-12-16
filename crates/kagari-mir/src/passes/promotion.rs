//! Release-only promotion of direct frame homes, after rotation. The plan is
//! private until all reaching definitions and parallel edge inputs are known.
//! No instruction evaluating a stored value is moved or speculated.
use crate::{
    function::{MirFunction, MirModule, MirTemp, dominance::BlockDominance},
    ids::{BlockId, LocalId, TempId},
    instruction::{Instruction, MirValue},
    passes::{Work, compaction},
    verify::MirVerificationError,
};
use kagari_exec::abi::representation::ValueType;

mod placement;

#[cfg(test)]
mod tests;

pub(super) fn apply(
    module: &mut MirModule,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    work.charge(0)?;
    // Reserve once per module. Recomputing half the remainder per function
    // could consume virtually the entire budget before copies and DCE run.
    let ceiling = work.used + work.limit.saturating_sub(work.used) / 2;
    for function in &mut module.functions {
        if work.used >= ceiling {
            break;
        }
        work.charge(1)?;
        // Suspension retains frame locations. Leave these functions alone
        // until promotion can account for both resume and watch demand.
        if function.effects.may_suspend || function.locals.len() == function.params.len() {
            continue;
        }
        try_commit(function, function.locals.len(), ceiling, work)?;
    }
    work.charge(0)
}

/// All homes from `required` onwards are temporary. Commit only
/// when ordinary SSA placement removes every use of those homes.
pub(super) fn try_commit(
    function: &mut MirFunction,
    required: usize,
    ceiling: usize,
    work: &mut Work<'_>,
) -> Result<bool, MirVerificationError> {
    let mut effort = Effort {
        remaining: ceiling.saturating_sub(work.used),
        work,
    };
    match prepare(function, &mut effort) {
        Ok(plan) if plan.promoted[required..].iter().all(|&ok| ok) => {
            plan.commit(function, work)?;
            Ok(true)
        }
        Ok(_) | Err(Stop::Skip) => Ok(false),
        Err(Stop::Failed(error)) => Err(error),
    }
}

// Frontier materialization and alias convergence need not be linear. Reserve
// headroom for later passes; actual visits always debit the shared Work, and
// cancellation or hard exhaustion is never converted to a successful skip.
struct Effort<'a, 'b> {
    remaining: usize,
    work: &'a mut Work<'b>,
}

enum Stop {
    Skip,
    Failed(MirVerificationError),
}

impl Effort<'_, '_> {
    fn charge(&mut self, cost: usize) -> Result<(), Stop> {
        self.remaining = self.remaining.checked_sub(cost).ok_or(Stop::Skip)?;
        self.work.charge(cost).map_err(Stop::Failed)
    }
}

fn prepare(function: &MirFunction, effort: &mut Effort<'_, '_>) -> Result<Plan, Stop> {
    let tree = BlockDominance::compute(function.entry, &function.blocks, |n| effort.charge(n))?;
    // SCCP can leave unreachable evidence blocks with uninitialized inputs.
    // Edge arity applies even to those blocks; never invent a filler value.
    if tree.rpo().len() != function.blocks.len() {
        #[cfg(debug_assertions)]
        effort.work.decision(function, format_args!(
            "stage=promotion rule=ssa outcome=missed reason=unreachable_predecessors reachable={} blocks={} planning_remaining={}",
            tree.rpo().len(), function.blocks.len(), effort.remaining
        ));
        return Err(Stop::Skip);
    }
    let mut plan = placement::place(function, &tree, effort)?;
    effort.charge(plan.promoted.len())?;
    if !plan.promoted.contains(&true) {
        return Err(Stop::Skip);
    }
    plan.rename(function, &tree, effort)?;
    plan.fold_parameters(function, &tree, effort)?;
    plan.assign_ids(function, effort)?;
    if plan.edit_cost > effort.remaining {
        return Err(Stop::Skip);
    }
    Ok(plan)
}

struct Parameter {
    block: BlockId,
    local: LocalId,
    value: MirValue,
    incoming: Vec<(BlockId, usize, MirValue)>,
}

struct Plan {
    promoted: Vec<bool>,
    parameters: Vec<Parameter>,
    by_block: Vec<Vec<usize>>,
    // Provisional parameter IDs follow the existing temps. Assign final IDs
    // only after folding trivial parameters and collecting deleted loads.
    aliases: Vec<Option<MirValue>>,
    reusable: Vec<TempId>,
    edit_cost: usize,
}

enum Visit {
    Enter(BlockId),
    Leave(usize),
}

impl Plan {
    fn new(function: &MirFunction, effort: &mut Effort<'_, '_>) -> Result<Self, Stop> {
        effort.charge(function.locals.len() + function.blocks.len() + function.temps.len())?;
        Ok(Self {
            promoted: vec![false; function.locals.len()],
            parameters: Vec::new(),
            by_block: vec![Vec::new(); function.blocks.len()],
            aliases: vec![None; function.temps.len()],
            reusable: Vec::new(),
            edit_cost: 0,
        })
    }

    fn add_parameter(&mut self, block: BlockId, local: LocalId, ty: ValueType) {
        let value = MirValue {
            temp: TempId::new(self.aliases.len()),
            ty,
        };
        self.aliases.push(None);
        self.by_block[block.index()].push(self.parameters.len());
        self.parameters.push(Parameter {
            block,
            local,
            value,
            incoming: Vec::new(),
        });
    }

    fn rename(
        &mut self,
        function: &MirFunction,
        tree: &BlockDominance,
        effort: &mut Effort<'_, '_>,
    ) -> Result<(), Stop> {
        effort.charge(function.locals.len())?;
        let mut current = vec![None; function.locals.len()];
        let mut undo = Vec::new();
        let mut pending = vec![Visit::Enter(function.entry)];
        while let Some(visit) = pending.pop() {
            effort.charge(1)?;
            let id = match visit {
                Visit::Leave(mark) => {
                    while undo.len() > mark {
                        effort.charge(1)?;
                        let (slot, old) = undo.pop().expect("scoped definition");
                        current[slot] = old;
                    }
                    continue;
                }
                Visit::Enter(id) => id,
            };
            pending.push(Visit::Leave(undo.len()));
            let block = &function.blocks[id.index()];
            for &index in &self.by_block[id.index()] {
                effort.charge(1)?;
                let param = &self.parameters[index];
                let slot = param.local.index();
                undo.push((slot, current[slot].replace(param.value)));
            }
            // One rewrite, a compaction scan and up to six column swaps per
            // retained instruction; deleting an instruction is cheaper.
            self.edit_cost = self.edit_cost.saturating_add(
                1 + 8 * block.instructions.len()
                    + block.edge_arguments[0].len()
                    + block.edge_arguments[1].len(),
            );
            for instruction in &block.instructions {
                let inputs = instruction.inputs().len();
                effort.charge(1 + inputs)?;
                self.edit_cost = self.edit_cost.saturating_add(inputs);
                match *instruction {
                    Instruction::StoreLocal { local, src } if self.promoted[local.index()] => {
                        let value = self.aliases[src.temp.index()].unwrap_or(src);
                        undo.push((local.index(), current[local.index()].replace(value)));
                    }
                    Instruction::LoadLocal { dst, local } if self.promoted[local.index()] => {
                        let value = current[local.index()].ok_or(Stop::Skip)?;
                        self.aliases[dst.temp.index()] = Some(value);
                        self.reusable.push(dst.temp);
                    }
                    Instruction::Move { dst, src } => {
                        self.aliases[dst.temp.index()] =
                            Some(self.aliases[src.temp.index()].unwrap_or(src));
                    }
                    _ => {}
                }
            }
            let term = block.terminator.as_ref().expect("verified terminator");
            for (ordinal, target) in term.successors().into_iter().enumerate() {
                effort.charge(1)?;
                for &index in &self.by_block[target.index()] {
                    effort.charge(1)?;
                    let param = &mut self.parameters[index];
                    let value = current[param.local.index()].ok_or(Stop::Skip)?;
                    param.incoming.push((id, ordinal, value));
                }
            }
            for &child in tree.children(id) {
                effort.charge(1)?;
                pending.push(Visit::Enter(child));
            }
        }
        Ok(())
    }

    fn fold_parameters(
        &mut self,
        function: &MirFunction,
        tree: &BlockDominance,
        effort: &mut Effort<'_, '_>,
    ) -> Result<(), Stop> {
        // A pair of distinct loads feeding an existing parameter can now be
        // one snapshot. Let the normal dead sweep remove its original column
        // on every edge; never shift an edge position while resolving inputs.
        let mut existing = Vec::new();
        for &id in tree.rpo() {
            let parameters = &function.blocks[id.index()].parameters;
            effort.charge(1 + parameters.len())?;
            for (position, &value) in parameters.iter().enumerate() {
                if value.ty != ValueType::Never
                    && !function
                        .carriers
                        .registers
                        .contains_key(&value.temp.index())
                {
                    existing.push((id, position, value));
                }
            }
        }
        // Each successful round eliminates at least one parameter. Both
        // directions matter: new loop parameters can feed old joins and vice versa.
        loop {
            let mut changed = false;
            for &(id, position, value) in &existing {
                let inputs = tree.predecessors(id).iter().map(|&(source, ordinal)| {
                    function.blocks[source.index()].edge_arguments[ordinal][position]
                });
                changed |= fold(&mut self.aliases, value, inputs, effort)?;
            }
            for param in &self.parameters {
                let inputs = param.incoming.iter().map(|&(_, _, value)| value);
                changed |= fold(&mut self.aliases, param.value, inputs, effort)?;
            }
            if !changed {
                return Ok(());
            }
        }
    }

    fn assign_ids(
        &mut self,
        function: &MirFunction,
        effort: &mut Effort<'_, '_>,
    ) -> Result<(), Stop> {
        // Close aliases in the original namespace before recycling any IDs.
        for index in 0..self.aliases.len() {
            effort.charge(1)?;
            if let Some(value) = self.aliases[index] {
                self.aliases[index] = Some(resolve(&self.aliases, value, effort)?);
            }
        }
        let base = function.temps.len();
        effort.charge(2 * self.parameters.len())?;
        let mut final_ids = vec![None; self.parameters.len()];
        self.parameters
            .retain(|p| self.aliases[p.value.temp.index()].is_none());
        let mut next = base;
        for param in &mut self.parameters {
            effort.charge(1)?;
            let slot = self.reusable.pop().unwrap_or_else(|| {
                let fresh = TempId::new(next);
                next += 1;
                fresh
            });
            final_ids[param.value.temp.index() - base] = Some(slot);
            param.value.temp = slot;
            self.edit_cost = self.edit_cost.saturating_add(4 + param.incoming.len());
        }
        // Never widen the verifier's dense per-point or per-block bitsets.
        let words = |temps: usize| (temps + function.locals.len()).div_ceil(64);
        if next > usize::from(u16::MAX) || words(next) > words(base) {
            return Err(Stop::Skip);
        }
        for value in self.aliases.iter_mut().flatten() {
            effort.charge(1)?;
            if let Some(index) = value.temp.index().checked_sub(base) {
                value.temp = final_ids[index].expect("resolved parameter");
            }
        }
        for param in &mut self.parameters {
            effort.charge(1)?;
            for (_, _, input) in &mut param.incoming {
                effort.charge(1)?;
                if let Some(alias) = self.aliases[input.temp.index()] {
                    *input = alias;
                } else if let Some(index) = input.temp.index().checked_sub(base) {
                    input.temp = final_ids[index].expect("retained parameter");
                }
            }
        }
        Ok(())
    }

    fn commit(
        self,
        function: &mut MirFunction,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let rewrite = |value: &mut MirValue| {
            if let Some(alias) = self.aliases[value.temp.index()] {
                *value = alias;
            }
        };
        for block in &mut function.blocks {
            work.charge(1)?;
            let mut remove = Vec::new();
            for (index, instruction) in block.instructions.iter_mut().enumerate() {
                work.charge(1 + instruction.inputs().len())?;
                match *instruction {
                    Instruction::LoadLocal { local, .. }
                    | Instruction::StoreLocal { local, .. }
                        if self.promoted[local.index()] =>
                    {
                        remove.push(index)
                    }
                    _ => instruction.rewrite_inputs(rewrite),
                }
            }
            block
                .terminator
                .as_mut()
                .expect("verified terminator")
                .rewrite_input(rewrite);
            for value in block.edge_arguments.iter_mut().flatten() {
                work.charge(1)?;
                rewrite(value);
            }
            if !remove.is_empty() {
                compaction::compact_block(block, remove.into_iter(), work)?;
            }
        }
        // All original uses have been rewritten. A deleted load can now
        // supply an ID to any promoted local, including one of another type.
        // Only ordinary values enter the pool. Cell carriers stay untouched.
        for param in self.parameters {
            work.charge(4)?;
            let MirValue { temp, ty } = param.value;
            if temp.index() == function.temps.len() {
                function.temps.push(MirTemp { ty });
            } else {
                debug_assert!(!function.carriers.registers.contains_key(&temp.index()));
                function.temps[temp.index()].ty = ty;
            }
            let semantic = function.semantic.locals[&param.local.index()].clone();
            function.semantic.registers.insert(temp.index(), semantic);
            function.blocks[param.block.index()]
                .parameters
                .push(param.value);
            for (id, ordinal, value) in param.incoming {
                work.charge(1)?;
                function.blocks[id.index()].edge_arguments[ordinal].push(value);
            }
        }
        Ok(())
    }
}

fn fold(
    aliases: &mut [Option<MirValue>],
    parameter: MirValue,
    inputs: impl Iterator<Item = MirValue>,
    effort: &mut Effort<'_, '_>,
) -> Result<bool, Stop> {
    effort.charge(1)?;
    if aliases[parameter.temp.index()].is_some() {
        return Ok(false);
    }
    let mut unique = None;
    for input in inputs {
        effort.charge(1)?;
        let value = resolve(aliases, input, effort)?;
        if value == parameter {
            continue;
        }
        if unique.is_some_and(|previous| previous != value) {
            return Ok(false);
        }
        unique = Some(value);
    }
    aliases[parameter.temp.index()] = unique;
    Ok(unique.is_some())
}

fn resolve(
    aliases: &[Option<MirValue>],
    mut value: MirValue,
    effort: &mut Effort<'_, '_>,
) -> Result<MirValue, Stop> {
    while let Some(next) = aliases[value.temp.index()] {
        effort.charge(1)?;
        value = next;
    }
    Ok(value)
}
