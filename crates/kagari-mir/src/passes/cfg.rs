//! Simplify verified SSA edges while preserving entry and loop boundaries.
use crate::{
    function::{BasicBlock, MirFunction, MirModule},
    ids::BlockId,
    instruction::{MirValue, Terminator},
    passes::{
        Work, compaction,
        dead::{BlockEdit, RemovalPlan},
    },
    verify::MirVerificationError,
};

use std::mem;

#[cfg(test)]
mod tests;

/// Edit verified SSA, then compact only the empty bypassed blocks and the
/// blocks whose bodies were moved. The caller must verify the edited module
/// before using its facts or planning the ordinary, evidence-aware dead sweep.
pub(super) fn apply(
    module: &mut MirModule,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    work.charge(0)?;
    let mut removals = RemovalPlan::default();
    for (index, function) in module.functions.iter_mut().enumerate() {
        if let Some(edits) = simplify(function, work)? {
            removals.blocks.push((index, edits));
        }
    }
    compaction::apply(module, &removals, work)
}

fn simplify(
    function: &mut MirFunction,
    work: &mut Work<'_>,
) -> Result<Option<Vec<BlockEdit>>, MirVerificationError> {
    work.charge(function.blocks.len())?;
    if !function
        .blocks
        .iter()
        .any(|block| removable_jump(block, work.release))
    {
        return Ok(None);
    }
    let mut graph = Graph::new(function, work)?;
    work.charge(function.blocks.len())?;
    let mut removed = vec![false; function.blocks.len()];
    graph.thread(function, &mut removed, work)?;
    graph.merge(function, &mut removed, work)?;
    work.charge(removed.len())?;
    Ok(removed.iter().any(|&remove| remove).then(|| {
        removed
            .into_iter()
            .map(|remove| {
                if remove {
                    BlockEdit::Remove
                } else {
                    BlockEdit::Keep {
                        dead_parameters: Vec::new(),
                    }
                }
            })
            .collect()
    }))
}

struct Graph {
    // Reachable blocks in reverse postorder. Unreachable blocks are not transformed,
    // but their edges still count: the dead pass may retain them as evidence.
    order: Vec<usize>,
    incoming: Vec<usize>,
    loop_boundary: Vec<bool>,
}

impl Graph {
    fn new(function: &MirFunction, work: &mut Work<'_>) -> Result<Self, MirVerificationError> {
        let count = function.blocks.len();
        work.charge(4 * count)?;
        let mut rank = vec![usize::MAX; count];
        let mut seen = vec![false; count];
        let mut order = Vec::new();
        let mut pending = vec![(function.entry.index(), false)];
        while let Some((index, leaving)) = pending.pop() {
            work.charge(1)?;
            if leaving {
                // Larger finish ranks are earlier in reverse postorder.
                rank[index] = order.len();
                order.push(index);
            } else if !mem::replace(&mut seen[index], true) {
                pending.push((index, true));
                pending.extend(
                    terminator(&function.blocks[index])
                        .successors()
                        .into_iter()
                        .map(|target| (target.index(), false)),
                );
            }
        }
        order.reverse();
        let mut incoming = vec![0; count];
        let mut loop_boundary = vec![false; count];
        for (source, block) in function.blocks.iter().enumerate() {
            work.charge(1)?;
            for target in terminator(block).successors() {
                let target = target.index();
                incoming[target] += 1;
                // Preserve both ends of every non-forward edge, including self
                // loops and irreducible entries. The remaining edges are acyclic.
                if seen[source] && rank[source] <= rank[target] {
                    loop_boundary[source] = true;
                    loop_boundary[target] = true;
                }
            }
        }
        Ok(Self {
            order,
            incoming,
            loop_boundary,
        })
    }

    fn thread(
        &mut self,
        function: &mut MirFunction,
        removed: &mut [bool],
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let Some(threadable) = Threadable::new(function, self, work)? else {
            return Ok(());
        };
        // A trampoline's outgoing edge has already been composed by the time an
        // incoming edge visits it. No per-edge walk through a chain is needed.
        for &source in self.order.iter().rev() {
            work.charge(1)?;
            if self.loop_boundary[source] {
                continue;
            }
            for (ordinal, via) in terminator(&function.blocks[source])
                .successors()
                .into_iter()
                .enumerate()
            {
                let via = via.index();
                if !threadable.blocks[via] {
                    continue;
                }
                let trampoline = &function.blocks[via];
                let Terminator::Jump(target) = *terminator(trampoline) else {
                    unreachable!("threadable jump");
                };
                let incoming = &function.blocks[source].edge_arguments[ordinal];
                let outgoing = &trampoline.edge_arguments[0];
                work.charge(1 + outgoing.len())?;
                let arguments = outgoing
                    .iter()
                    .map(|&value| match threadable.parameters[value.temp.index()] {
                        Some((owner, position)) if owner == via => incoming[position],
                        _ => value,
                    })
                    .collect();
                let block = &mut function.blocks[source];
                retarget(block, ordinal, target);
                block.edge_arguments[ordinal] = arguments;
                self.incoming[via] -= 1;
                self.incoming[target.index()] += 1;
            }
        }
        // Drop only trampolines with no remaining callers, counting even edges
        // from unreachable blocks that might carry lexical or native evidence.
        for &index in &self.order {
            work.charge(1)?;
            if threadable.blocks[index] && self.incoming[index] == 0 {
                let Terminator::Jump(target) = *terminator(&function.blocks[index]) else {
                    unreachable!("threadable jump");
                };
                removed[index] = true;
                self.incoming[target.index()] -= 1;
            }
        }
        Ok(())
    }

    fn merge(
        &self,
        function: &mut MirFunction,
        removed: &mut [bool],
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        let mut replacements = None;
        for &source in &self.order {
            work.charge(1)?;
            if removed[source] || self.loop_boundary[source] {
                continue;
            }
            while let Some(target) = self.merge_target(function, source, work.release) {
                let [head, tail] = function
                    .blocks
                    .get_disjoint_mut([source, target])
                    .expect("forward edge between distinct blocks");
                work.charge(1 + tail.parameters.len() + tail.instructions.len())?;
                if !tail.parameters.is_empty() {
                    let aliases = match &mut replacements {
                        Some(aliases) => aliases,
                        None => {
                            work.charge(function.temps.len())?;
                            replacements.insert(vec![None; function.temps.len()])
                        }
                    };
                    for (parameter, &argument) in
                        tail.parameters.iter().zip(&head.edge_arguments[0])
                    {
                        // Within a chain, an argument can be a parameter from an
                        // earlier absorbed block. Store its final representative.
                        aliases[parameter.temp.index()] =
                            Some(aliases[argument.temp.index()].unwrap_or(argument));
                    }
                }
                head.instructions.append(&mut tail.instructions);
                head.instruction_spans.append(&mut tail.instruction_spans);
                head.instruction_scopes.append(&mut tail.instruction_scopes);
                head.terminator = tail.terminator.take();
                head.terminator_span = tail.terminator_span;
                head.terminator_scope = tail.terminator_scope;
                head.edge_arguments = mem::take(&mut tail.edge_arguments);
                removed[target] = true;
            }
        }
        if let Some(aliases) = replacements {
            rewrite_uses(function, removed, &aliases, work)?;
        }
        Ok(())
    }

    fn merge_target(&self, function: &MirFunction, source: usize, release: bool) -> Option<usize> {
        let head = &function.blocks[source];
        if !removable_jump(head, release) {
            return None;
        }
        let Terminator::Jump(target) = *terminator(head) else {
            unreachable!("removable jump");
        };
        let target = target.index();
        if target == function.entry.index()
            || self.incoming[target] != 1
            || self.loop_boundary[target]
        {
            return None;
        }
        if source == function.entry.index() && head.instructions.is_empty() {
            // Backends use the first emitted point for the function-entry
            // origin. Don't replace an empty entry with a different origin.
            let tail = &function.blocks[target];
            let first = tail
                .instruction_spans
                .first()
                .copied()
                .or(tail.terminator_span);
            let scope = tail
                .instruction_scopes
                .first()
                .copied()
                .or(tail.terminator_scope);
            if first.unwrap_or_default() != head.terminator_span.unwrap_or_default()
                || scope != head.terminator_scope
            {
                return None;
            }
        }
        Some(target)
    }
}

struct Threadable {
    blocks: Vec<bool>,
    // Owner and ordinal of a candidate trampoline parameter, indexed by temp.
    parameters: Vec<Option<(usize, usize)>>,
}

impl Threadable {
    fn new(
        function: &MirFunction,
        graph: &Graph,
        work: &mut Work<'_>,
    ) -> Result<Option<Self>, MirVerificationError> {
        work.charge(function.blocks.len())?;
        let mut blocks = vec![false; function.blocks.len()];
        for &index in &graph.order {
            work.charge(1)?;
            let block = &function.blocks[index];
            blocks[index] = index != function.entry.index()
                && !graph.loop_boundary[index]
                && block.instructions.is_empty()
                && removable_jump(block, work.release);
        }
        if !blocks.iter().any(|&candidate| candidate) {
            return Ok(None);
        }
        work.charge(function.temps.len())?;
        let mut parameters = vec![None; function.temps.len()];
        let mut has_parameters = false;
        for &index in &graph.order {
            work.charge(1)?;
            if blocks[index] {
                let values = &function.blocks[index].parameters;
                work.charge(values.len())?;
                has_parameters |= !values.is_empty();
                for (position, value) in values.iter().enumerate() {
                    parameters[value.temp.index()] = Some((index, position));
                }
            }
        }
        if has_parameters {
            // Bypassing a definition is valid only if it is used solely to
            // construct that trampoline's own outgoing argument vector.
            visit_uses(function, work, |source, value| {
                if let Some((owner, _)) = parameters[value.temp.index()]
                    && source != owner
                {
                    blocks[owner] = false;
                }
            })?;
        }
        Ok(Some(Self { blocks, parameters }))
    }
}

fn visit_uses(
    function: &MirFunction,
    work: &mut Work<'_>,
    mut visit: impl FnMut(usize, MirValue),
) -> Result<(), MirVerificationError> {
    for (source, block) in function.blocks.iter().enumerate() {
        work.charge(1)?;
        for instruction in &block.instructions {
            work.charge(1)?;
            let inputs = instruction.inputs();
            work.charge(inputs.len())?;
            for value in inputs {
                visit(source, value);
            }
        }
        if let Some(value) = terminator(block).input() {
            visit(source, value);
        }
        for &value in block.edge_arguments.iter().flatten() {
            work.charge(1)?;
            visit(source, value);
        }
    }
    Ok(())
}

fn rewrite_uses(
    function: &mut MirFunction,
    removed: &[bool],
    aliases: &[Option<MirValue>],
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let rewrite = |value: &mut MirValue| {
        if let Some(alias) = aliases[value.temp.index()] {
            debug_assert_eq!(value.ty, alias.ty);
            *value = alias;
        }
    };
    for (block, &remove) in function.blocks.iter_mut().zip(removed) {
        work.charge(1)?;
        if remove {
            continue;
        }
        for instruction in &mut block.instructions {
            work.charge(1 + instruction.inputs().len())?;
            instruction.rewrite_inputs(rewrite);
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
    }
    Ok(())
}

fn retarget(block: &mut BasicBlock, ordinal: usize, target: BlockId) {
    match (block.terminator.as_mut(), ordinal) {
        (
            Some(
                Terminator::Jump(next)
                | Terminator::Branch {
                    then_block: next, ..
                },
            ),
            0,
        )
        | (
            Some(Terminator::Branch {
                else_block: next, ..
            }),
            1,
        ) => *next = target,
        _ => unreachable!("verified successor ordinal"),
    }
}

fn removable_jump(block: &BasicBlock, release: bool) -> bool {
    // Only Release can discard a forward jump's own stop. The graph checks
    // still exclude loop boundaries; moved instructions keep their own scopes.
    matches!(block.terminator, Some(Terminator::Jump(_)))
        && (release || (block.terminator_span.is_none() && block.terminator_scope == Some(0)))
}

fn terminator(block: &BasicBlock) -> &Terminator {
    block.terminator.as_ref().expect("verified terminator")
}
