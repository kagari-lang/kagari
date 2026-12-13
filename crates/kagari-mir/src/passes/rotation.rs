//! Duplicate bounded scalar guards on dominated jump backedges. The original
//! header remains the entry guard. A latch evaluates its guard on the incoming
//! tuple, not on the previous iteration's header parameters.
use crate::{
    function::{BasicBlock, MirFunction, MirModule, MirTemp, dominance::BlockDominance},
    ids::{BlockId, TempId},
    instruction::{Instruction, MirValue, Terminator},
    passes::Work,
    verify::MirVerificationError,
};
use kagari_exec::abi::representation::ValueType;
use std::{collections::BTreeMap, ops::Range};

#[cfg(test)]
mod tests;

const MAX_CONDITION: usize = 16;
const MAX_DUPLICATED: usize = 256;

type Replacements = BTreeMap<usize, MirValue>;

pub(super) fn apply(
    module: &mut MirModule,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    for function in &mut module.functions {
        rotate(function, work)?;
    }
    Ok(())
}

fn rotate(function: &mut MirFunction, work: &mut Work<'_>) -> Result<(), MirVerificationError> {
    if function.effects.may_suspend {
        return Ok(());
    }
    work.charge(function.blocks.len())?;
    let mut jump_target = vec![false; function.blocks.len()];
    for block in &function.blocks {
        work.charge(1)?;
        if let Some(Terminator::Jump(target)) = block.terminator {
            jump_target[target.index()] = true;
        }
    }
    let mut headers = Vec::new();
    for (index, block) in function.blocks.iter().enumerate() {
        work.charge(1)?;
        if jump_target[index]
            && matches!(block.terminator, Some(Terminator::Branch { .. }))
            && block.instructions.len() <= MAX_CONDITION
            && block.parameters.len() <= MAX_CONDITION
            && (!block.parameters.is_empty()
                || (!block.instructions.is_empty()
                    && block.edge_arguments.iter().all(Vec::is_empty)))
        {
            headers.push(index);
        }
    }
    if headers.is_empty() {
        return Ok(());
    }
    let tree = BlockDominance::compute(function.entry, &function.blocks, |n| work.charge(n))?;
    let loops = Backedges::collect(function, &tree, work)?;
    work.charge(headers.len())?;
    headers.retain(|&id| !loops.latches[id].is_empty());
    if headers.is_empty() {
        return Ok(());
    }
    let uses = Uses::collect(function, &headers, work)?;
    let mut plans = Vec::new();
    let mut growth = 0;
    let mut edit_cost = 0;
    for header in headers {
        work.charge(1)?;
        let block = &function.blocks[header];
        let copies = loops.latches[header].len();
        let arguments = block.edge_arguments[0].len() + block.edge_arguments[1].len();
        // Count edge copies too, including a parameter-only boolean guard.
        let width = block.instructions.len().max(1) + arguments;
        if width.saturating_mul(copies) > MAX_DUPLICATED - growth
            || !closed_condition(block, header, &uses.users, work)?
        {
            continue;
        }
        let Some(plan) = Plan::new(function, header, &tree, &loops, &uses, work)? else {
            continue;
        };
        let forwarded = plan.forward[0].len() + plan.forward[1].len();
        let added = (width + forwarded) * copies + 2 * forwarded;
        if added > MAX_DUPLICATED - growth {
            continue;
        }
        // Each cloned operation has at most two inputs. Reserve all latches,
        // both argument lists and direct-use rewrites before editing any CFG.
        let cost = plan.rewrite_cost.saturating_add(
            (3 * width + block.parameters.len() + forwarded) * copies + 3 * forwarded + arguments,
        );
        if cost
            > work
                .limit
                .saturating_sub(work.used)
                .saturating_sub(edit_cost)
        {
            continue;
        }
        growth += added;
        edit_cost += cost;
        plans.push(plan);
    }
    if edit_cost > work.limit.saturating_sub(work.used)
        || function.temps.len().saturating_add(growth) > usize::from(u16::MAX)
    {
        return Ok(());
    }
    work.charge(edit_cost)?;
    // All decisions use one immutable CFG. Rewrite the original uses before
    // copying any guard: a nested guard can read an enclosing parameter.
    for plan in &mut plans {
        plan.forward_uses(function, work)?;
    }
    for plan in plans {
        // Branch headers cannot themselves be Jump latches.
        let condition = function.blocks[plan.header].clone();
        for &latch in &loops.latches[plan.header] {
            work.charge(0)?;
            append_condition(function, latch, &condition);
        }
    }
    Ok(())
}

struct Backedges {
    latches: Vec<Vec<usize>>,
    subtrees: Vec<Range<usize>>,
}

impl Backedges {
    fn collect(
        function: &MirFunction,
        tree: &BlockDominance,
        work: &mut Work<'_>,
    ) -> Result<Self, MirVerificationError> {
        work.charge(2 * function.blocks.len())?;
        let mut latches = vec![Vec::new(); function.blocks.len()];
        let mut subtrees = vec![0..0; function.blocks.len()];
        let mut pending = vec![(function.entry, false)];
        // Zero is reserved for unreachable blocks; an open interval marks an
        // active ancestor, i.e. a dominator of the current jump source.
        let mut next = 1;
        while let Some((id, leaving)) = pending.pop() {
            work.charge(1)?;
            if leaving {
                subtrees[id.index()].end = next;
                continue;
            }
            subtrees[id.index()] = next..usize::MAX;
            next += 1;
            if let Some(Terminator::Jump(target)) = function.blocks[id.index()].terminator
                && subtrees[target.index()].end == usize::MAX
            {
                latches[target.index()].push(id.index());
            }
            pending.push((id, true));
            pending.extend(tree.children(id).iter().map(|&child| (child, false)));
        }
        Ok(Self { latches, subtrees })
    }
}

#[derive(Clone)]
enum Users {
    None,
    OneBlock(usize),
    MultipleBlocks,
    HeaderParameter(Vec<usize>),
}

impl Users {
    fn record(&mut self, block: usize) {
        match self {
            Self::None => *self = Self::OneBlock(block),
            Self::OneBlock(other) if *other != block => *self = Self::MultipleBlocks,
            Self::HeaderParameter(sites) if sites.last() != Some(&block) => sites.push(block),
            _ => {}
        }
    }
}

struct Uses {
    users: Vec<Users>,
    rewrite_cost: Vec<usize>,
}

impl Uses {
    fn collect(
        function: &MirFunction,
        headers: &[usize],
        work: &mut Work<'_>,
    ) -> Result<Self, MirVerificationError> {
        // Verified definitions are unique. Only candidate parameters need
        // individual use blocks; instruction results must stay in the guard.
        work.charge(function.temps.len() + function.blocks.len())?;
        let mut users = vec![Users::None; function.temps.len()];
        for &header in headers {
            for param in &function.blocks[header].parameters {
                work.charge(1)?;
                users[param.temp.index()] = Users::HeaderParameter(Vec::new());
            }
        }
        let mut rewrite_cost = Vec::with_capacity(function.blocks.len());
        for (index, block) in function.blocks.iter().enumerate() {
            work.charge(1)?;
            let mut cost = 1;
            for instruction in &block.instructions {
                let inputs = instruction.inputs();
                work.charge(1 + inputs.len())?;
                cost += 1 + inputs.len();
                for input in inputs {
                    users[input.temp.index()].record(index);
                }
            }
            if let Some(input) = block.terminator.as_ref().and_then(Terminator::input) {
                users[input.temp.index()].record(index);
            }
            for input in block.edge_arguments.iter().flatten() {
                work.charge(1)?;
                cost += 1;
                users[input.temp.index()].record(index);
            }
            rewrite_cost.push(cost);
        }
        Ok(Self {
            users,
            rewrite_cost,
        })
    }
}

struct Plan {
    header: usize,
    forward: [Vec<MirValue>; 2],
    aliases: [Replacements; 2],
    // Original use block -> ordinal of its unique dominating successor.
    sites: BTreeMap<usize, usize>,
    rewrite_cost: usize,
}

impl Plan {
    fn new(
        function: &MirFunction,
        header: usize,
        tree: &BlockDominance,
        loops: &Backedges,
        uses: &Uses,
        work: &mut Work<'_>,
    ) -> Result<Option<Self>, MirVerificationError> {
        let block = &function.blocks[header];
        let targets = block.terminator.as_ref().expect("branch").successors();
        let mut plan = Self {
            header,
            forward: Default::default(),
            aliases: Default::default(),
            sites: BTreeMap::new(),
            rewrite_cost: 0,
        };
        for &param in &block.parameters {
            work.charge(1)?;
            let Users::HeaderParameter(sites) = &uses.users[param.temp.index()] else {
                unreachable!("candidate parameter")
            };
            let mut needed = [false; 2];
            for &site in sites {
                work.charge(1)?;
                if site == header {
                    continue;
                }
                // After bypassing the guard, a direct use must see this
                // iteration's value. A break, side entrance or reconvergence
                // needing general SSA repair is outside this transformation.
                let Some(ordinal) = targets.iter().position(|&target| {
                    tree.idom(target) == Some(BlockId::new(header))
                        && tree.predecessors(target).len() == 1
                        && loops.subtrees[target.index()].contains(&loops.subtrees[site].start)
                }) else {
                    return Ok(None);
                };
                needed[ordinal] = true;
                if plan.sites.insert(site, ordinal).is_none() {
                    plan.rewrite_cost = plan.rewrite_cost.saturating_add(uses.rewrite_cost[site]);
                }
            }
            for (ordinal, needed) in needed.into_iter().enumerate() {
                if !needed {
                    continue;
                }
                // The successor has just this incoming edge. A matching
                // column will already receive the right snapshot on each latch.
                let args = &block.edge_arguments[ordinal];
                work.charge(args.len())?;
                if let Some(column) = args.iter().position(|&arg| arg == param) {
                    let value = function.blocks[targets[ordinal].index()].parameters[column];
                    plan.aliases[ordinal].insert(param.temp.index(), value);
                } else {
                    plan.forward[ordinal].push(param);
                }
            }
        }
        Ok(Some(plan))
    }

    fn forward_uses(
        &mut self,
        function: &mut MirFunction,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let targets = function.blocks[self.header]
            .terminator
            .as_ref()
            .expect("branch")
            .successors();

        for (ordinal, target) in targets.into_iter().enumerate() {
            for &param in &self.forward[ordinal] {
                let value = fresh(function, param);
                function.blocks[target.index()].parameters.push(value);
                function.blocks[self.header].edge_arguments[ordinal].push(param);
                self.aliases[ordinal].insert(param.temp.index(), value);
            }
        }
        for (&site, &ordinal) in &self.sites {
            work.charge(0)?;
            let block = &mut function.blocks[site];
            let rewrite = |input: &mut MirValue| substitute(input, &self.aliases[ordinal]);
            for instruction in &mut block.instructions {
                work.charge(0)?;
                instruction.rewrite_inputs(rewrite);
            }
            block
                .terminator
                .as_mut()
                .expect("verified terminator")
                .rewrite_input(rewrite);
            for input in block.edge_arguments.iter_mut().flatten() {
                work.charge(0)?;
                rewrite(input);
            }
        }
        Ok(())
    }
}

fn scalar(ty: ValueType) -> bool {
    matches!(
        ty,
        ValueType::Unit
            | ValueType::Bool
            | ValueType::Char
            | ValueType::I32
            | ValueType::I64
            | ValueType::U64
            | ValueType::F32
            | ValueType::F64
    )
}

fn closed_condition(
    block: &BasicBlock,
    header: usize,
    users: &[Users],
    work: &mut Work<'_>,
) -> Result<bool, MirVerificationError> {
    work.charge(block.parameters.len())?;
    if block.parameters.iter().any(|p| !scalar(p.ty)) {
        return Ok(false);
    }
    let mut outputs = BTreeMap::new();
    for param in &block.parameters {
        outputs.insert(param.temp.index(), param.ty);
    }
    for instruction in &block.instructions {
        let inputs = instruction.inputs();
        work.charge(1 + inputs.len())?;
        // A checked operation still runs exactly once, after the entire
        // latch prefix, on precisely the path that used to enter the guard.
        if !matches!(
            instruction,
            Instruction::LoadConst { .. }
                | Instruction::LoadLocal { .. }
                | Instruction::Move { .. }
                | Instruction::Unary { .. }
                | Instruction::Binary { .. }
                | Instruction::Numeric { .. }
                | Instruction::Convert { .. }
        ) || inputs.iter().any(|input| {
            // External SSA scalars already dominate the verified header, so
            // they also dominate every selected latch (e.g. a loop limit).
            !scalar(input.ty)
                || (block.parameters.is_empty() && !outputs.contains_key(&input.temp.index()))
        }) {
            return Ok(false);
        }
        let dst = instruction.output().expect("scalar guard output");
        let confined = match users[dst.temp.index()] {
            Users::None => true,
            Users::OneBlock(id) => id == header,
            _ => false,
        };
        if !scalar(dst.ty) || !confined {
            return Ok(false);
        }
        outputs.insert(dst.temp.index(), dst.ty);
    }
    Ok(block
        .terminator
        .as_ref()
        .and_then(Terminator::input)
        .is_some_and(|cond| outputs.contains_key(&cond.temp.index())))
}

fn fresh(function: &mut MirFunction, original: MirValue) -> MirValue {
    let temp = TempId::new(function.temps.len());
    let semantic = function.semantic.registers[&original.temp.index()].clone();
    function.semantic.registers.insert(temp.index(), semantic);
    function.temps.push(MirTemp { ty: original.ty });
    MirValue {
        temp,
        ty: original.ty,
    }
}

fn substitute(input: &mut MirValue, replacements: &Replacements) {
    if let Some(&value) = replacements.get(&input.temp.index()) {
        *input = value;
    }
}

fn append_condition(function: &mut MirFunction, latch: usize, condition: &BasicBlock) {
    // Bind every parameter to the old jump's argument simultaneously. A
    // permutation must never chase a replacement through another column.
    let mut replacements: Replacements = condition
        .parameters
        .iter()
        .zip(&function.blocks[latch].edge_arguments[0])
        .map(|(param, &arg)| (param.temp.index(), arg))
        .collect();
    for original in &condition.instructions {
        let old = original.output().expect("closed scalar condition output");
        let dst = fresh(function, old);
        let mut instruction = original.clone();
        instruction.rewrite_inputs(|input| substitute(input, &replacements));
        match &mut instruction {
            Instruction::LoadConst { dst: output, .. }
            | Instruction::LoadLocal { dst: output, .. }
            | Instruction::Move { dst: output, .. }
            | Instruction::Unary { dst: output, .. }
            | Instruction::Binary { dst: output, .. }
            | Instruction::Numeric { dst: output, .. }
            | Instruction::Convert { dst: output, .. } => *output = dst,
            _ => unreachable!("closed scalar condition"),
        }
        replacements.insert(old.temp.index(), dst);
        function.blocks[latch].instructions.push(instruction);
    }
    let block = &mut function.blocks[latch];
    block
        .instruction_spans
        .extend_from_slice(&condition.instruction_spans);
    block
        .instruction_scopes
        .extend_from_slice(&condition.instruction_scopes);
    block.terminator = condition.terminator.clone();
    block
        .terminator
        .as_mut()
        .expect("condition branch")
        .rewrite_input(|input| substitute(input, &replacements));
    block.edge_arguments.clone_from(&condition.edge_arguments);
    for input in block.edge_arguments.iter_mut().flatten() {
        substitute(input, &replacements);
    }
    block.terminator_span = condition.terminator_span;
    block.terminator_scope = condition.terminator_scope;
}
