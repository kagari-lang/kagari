//! Canonical SSA construction for generated local homes, independent of opt level.
use super::Work;
use crate::{
    function::{BasicBlock, MirFunction, MirTemp, MirTy, TempBuffer, dominance::BlockDominance},
    ids::{BlockId, InstanceId, LocalId, TempId},
    instruction::{Instruction, MirValue},
    verify::{MirVerificationError, MirVerificationErrorKind as Error},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_exec::abi::representation::{ValueType, semantic_representation};
use kagari_types::ty::Ty;
use std::{
    collections::{BTreeMap, HashSet},
    mem,
};

#[cfg(test)]
mod tests;

/// Promote proved, private scratch homes in compiler-produced MIR after exact
/// local/register types are available and before source-origin capture and verification.
/// The ordinary temporaries must already be in SSA form, and the compiler must
/// still verify the whole result. This is not an admission path for arbitrary MIR.
/// On cancellation or work/slot limit errors, discard the unpublished function.
pub fn promote(
    function: &mut MirFunction,
    max_work: usize,
    cancel: &CancellationToken,
) -> Result<(), MirVerificationError> {
    let mut work = Work {
        used: 0,
        limit: max_work,
        cancel,
    };
    work.charge(0)?;
    // Authored lowering keeps every observable binding in a debugger home.
    if function.locals.len() == function.debug.locals.len() {
        return Ok(());
    }
    let mut homes = candidates(function, &mut work)?;
    if !homes.iter().any(Option::is_some) {
        return Ok(());
    }
    check_cfg(function, &mut work)?;
    let tree = BlockDominance::compute(function.entry, &function.blocks, |cost| work.charge(cost))?;
    inspect_accesses(function, &tree, &mut homes, &mut work)?;
    let parameters = place_parameters(function, &tree, &mut homes, &mut work)?;
    if homes.iter().any(Option::is_some) {
        let remap = compact_homes(function, &homes, &mut work)?;
        rename(function, &tree, &homes, &parameters, &remap, &mut work)?;
    }
    Ok(())
}

struct Home {
    ty: Ty,
    stores: HashSet<BlockId>,
    store_order: Vec<BlockId>,
    upward_loads: Vec<BlockId>,
}

fn candidates(
    function: &MirFunction,
    work: &mut Work<'_>,
) -> Result<Vec<Option<Home>>, MirVerificationError> {
    work.charge(function.locals.len())?;
    let mut homes = Vec::with_capacity(function.locals.len());
    for (index, local) in function.locals.iter().enumerate() {
        work.charge(1)?;
        let home = function.semantic.locals.get(&index).filter(|ty| {
            !matches!(
                local.ty,
                ValueType::Never | ValueType::Generic | ValueType::HostHandle
            ) && ty.is_concrete()
                && semantic_representation(ty) == local.ty
                && !function.carriers.locals.contains_key(&index)
        });
        homes.push(home.map(|ty| Home {
            ty: ty.clone(),
            stores: HashSet::new(),
            store_order: Vec::new(),
            upward_loads: Vec::new(),
        }));
    }
    let protected = function
        .params
        .iter()
        .map(|param| param.local)
        .chain(function.debug.locals.iter().map(|local| local.local))
        .chain(
            function
                .debug
                .lexical_scopes
                .iter()
                .filter_map(|scope| scope.local),
        );
    for local in protected {
        work.charge(1)?;
        *homes
            .get_mut(local.index())
            .ok_or_else(|| error(function.id, None, Error::InvalidLocal(local)))? = None;
    }
    Ok(homes)
}

fn check_cfg(function: &MirFunction, work: &mut Work<'_>) -> Result<(), MirVerificationError> {
    let count = function.blocks.len();
    if function.entry.index() >= count {
        return Err(error(
            function.id,
            None,
            Error::InvalidBlock(function.entry),
        ));
    }
    for (index, block) in function.blocks.iter().enumerate() {
        work.charge(1)?;
        let id = Some(BlockId::new(index));
        let term = block
            .terminator
            .as_ref()
            .ok_or_else(|| error(function.id, id, Error::MissingTerminator))?;
        if block.instructions.len() != block.instruction_spans.len()
            || block.instructions.len() != block.instruction_scopes.len()
        {
            return Err(error(function.id, id, Error::InvalidDebugMetadata));
        }
        for target in term.successors() {
            if target.index() >= count {
                return Err(error(function.id, id, Error::InvalidBlock(target)));
            }
        }
    }
    Ok(())
}

fn inspect_accesses(
    function: &MirFunction,
    tree: &BlockDominance,
    homes: &mut [Option<Home>],
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    for (index, block) in function.blocks.iter().enumerate() {
        work.charge(1)?;
        let block_id = BlockId::new(index);
        let reachable = reachable(tree, function.entry, block_id);
        for instruction in &block.instructions {
            work.charge(1)?;
            let (local, value, store) = match *instruction {
                Instruction::LoadLocal { dst, local } => (local, dst, false),
                Instruction::StoreLocal { local, src } => (local, src, true),

                _ => continue,
            };
            // LocalIds have no address-taking use in MIR; paths and captures
            // take values, never the frame home. Only direct accesses appear here.
            let slot = homes
                .get_mut(local.index())
                .ok_or_else(|| error(function.id, Some(block_id), Error::InvalidLocal(local)))?;
            let Some(home) = slot else { continue };
            if !reachable
                || function.locals[local.index()].ty != value.ty
                || function
                    .temps
                    .get(value.temp.index())
                    .is_none_or(|temp| temp.ty != value.ty)
                || function.temp_type(value.temp) != Some(MirTy::Value(&home.ty))
            {
                *slot = None;
            } else if store {
                if home.stores.insert(block_id) {
                    home.store_order.push(block_id);
                }
            } else if !home.stores.contains(&block_id)
                && home.upward_loads.last() != Some(&block_id)
            {
                home.upward_loads.push(block_id);
            }
        }
    }

    Ok(())
}

fn reachable(tree: &BlockDominance, entry: BlockId, id: BlockId) -> bool {
    id == entry || tree.idom(id).is_some()
}

// Walking backwards from loads before the first store simultaneously computes
// pruned liveness and proves initialization: no load may see function entry
// without first crossing a store. A visited set terminates cycles without
// treating a backedge definition as an initial value.
fn live_in(
    home: &Home,
    tree: &BlockDominance,
    entry: BlockId,
    work: &mut Work<'_>,
) -> Result<Option<HashSet<BlockId>>, MirVerificationError> {
    work.charge(home.upward_loads.len())?;
    let mut pending = home.upward_loads.clone();
    let mut live = HashSet::new();
    while let Some(id) = pending.pop() {
        work.charge(1)?;
        if id == entry {
            return Ok(None);
        }
        if live.insert(id) {
            for &(pred, _) in tree.predecessors(id) {
                work.charge(1)?;
                if reachable(tree, entry, pred) && !home.stores.contains(&pred) {
                    pending.push(pred);
                }
            }
        }
    }
    Ok(Some(live))
}

// Runner form of the dominance frontier. Publish each (runner, join) pair
// once, even with parallel edges or intersecting predecessor chains.
fn frontiers(
    tree: &BlockDominance,
    blocks: usize,
    work: &mut Work<'_>,
) -> Result<Vec<Vec<BlockId>>, MirVerificationError> {
    work.charge(blocks)?;
    let mut frontier = vec![Vec::new(); blocks];
    let entry = tree.rpo()[0];
    for &join in &tree.rpo()[1..] {
        work.charge(1)?;
        let parent = tree.idom(join).expect("reachable join");
        for &(pred, _) in tree.predecessors(join) {
            work.charge(1)?;
            if !reachable(tree, entry, pred) {
                continue;
            }
            let mut runner = pred;
            while runner != parent {
                work.charge(1)?;
                let joins = &mut frontier[runner.index()];
                if joins.last() == Some(&join) {
                    break;
                }
                joins.push(join);
                runner = tree
                    .idom(runner)
                    .expect("join dominator dominates its predecessors");
            }
        }
    }
    Ok(frontier)
}

fn parameter_blocks(
    home: &Home,
    live: &HashSet<BlockId>,
    frontier: &[Vec<BlockId>],
    tree: &BlockDominance,
    work: &mut Work<'_>,
) -> Result<Option<Vec<BlockId>>, MirVerificationError> {
    work.charge(home.store_order.len())?;
    let mut pending = home.store_order.clone();
    let mut placed = HashSet::new();
    let mut blocks = Vec::new();
    while let Some(id) = pending.pop() {
        work.charge(1)?;
        for &join in &frontier[id.index()] {
            work.charge(1)?;
            if !live.contains(&join) || !placed.insert(join) {
                continue;
            }
            for &(pred, _) in tree.predecessors(join) {
                work.charge(1)?;
                // Even a dead edge needs an exact argument in verified MIR.
                // Do not invent a placeholder value on an unreachable path.
                if !reachable(tree, tree.rpo()[0], pred) {
                    return Ok(None);
                }
            }
            blocks.push(join);
            if !home.stores.contains(&join) {
                pending.push(join);
            }
        }
    }
    Ok(Some(blocks))
}

type BlockParameters = Vec<Vec<(usize, MirValue)>>;

fn place_parameters(
    function: &mut MirFunction,
    tree: &BlockDominance,
    homes: &mut [Option<Home>],
    work: &mut Work<'_>,
) -> Result<BlockParameters, MirVerificationError> {
    work.charge(function.blocks.len())?;
    let mut parameters = vec![Vec::new(); function.blocks.len()];
    let mut frontier = None;
    for (index, slot) in homes.iter_mut().enumerate() {
        work.charge(1)?;
        let Some(home) = slot else { continue };
        let Some(live) = live_in(home, tree, function.entry, work)? else {
            *slot = None;
            continue;
        };
        if live.is_empty() {
            continue;
        }
        if frontier.is_none() {
            frontier = Some(frontiers(tree, function.blocks.len(), work)?);
        }
        let frontier = frontier.as_deref().expect("frontiers computed");
        let Some(blocks) = parameter_blocks(home, &live, frontier, tree, work)? else {
            *slot = None;
            continue;
        };
        for id in blocks {
            work.charge(1)?;
            let parameter = new_temp(
                function.id,
                &mut function.temps,
                &mut function.semantic.registers,
                &home.ty,
            )?;
            parameters[id.index()].push((index, parameter));
            function.blocks[id.index()].parameters.push(parameter);
        }
    }
    Ok(parameters)
}

fn new_temp(
    function: InstanceId,
    temps: &mut TempBuffer,
    registers: &mut BTreeMap<usize, Ty>,
    semantic: &Ty,
) -> Result<MirValue, MirVerificationError> {
    let index = temps.len();
    let limit = usize::from(u16::MAX);
    if index >= limit {
        return Err(error(
            function,
            None,
            Error::Limit {
                resource: "temporaries",
                limit,
            },
        ));
    }
    let ty = semantic_representation(semantic);
    temps.push(MirTemp { ty });
    registers.insert(index, semantic.clone());
    Ok(MirValue {
        temp: TempId::new(index),
        ty,
    })
}

fn compact_homes(
    function: &mut MirFunction,
    homes: &[Option<Home>],
    work: &mut Work<'_>,
) -> Result<Vec<Option<LocalId>>, MirVerificationError> {
    work.charge(homes.len())?;
    let mut remap = Vec::with_capacity(homes.len());
    for (old, local) in mem::take(&mut function.locals).into_iter().enumerate() {
        work.charge(1)?;
        remap.push(if homes[old].is_some() {
            None
        } else {
            let id = LocalId::new(function.locals.len());
            function.locals.push(local);
            Some(id)
        });
    }
    for (old, ty) in mem::take(&mut function.semantic.locals) {
        work.charge(1)?;
        match remap.get(old) {
            Some(Some(new)) => {
                function.semantic.locals.insert(new.index(), ty);
            }
            Some(None) => {}
            None => {
                function.semantic.locals.insert(old, ty);
            }
        }
    }
    for (old, carrier) in mem::take(&mut function.carriers.locals) {
        work.charge(1)?;
        let new = remap
            .get(old)
            .copied()
            .flatten()
            .ok_or_else(|| error(function.id, None, Error::InvalidLocal(LocalId::new(old))))?;
        function.carriers.locals.insert(new.index(), carrier);
    }
    let locals = function
        .params
        .iter_mut()
        .map(|param| &mut param.local)
        .chain(
            function
                .debug
                .locals
                .iter_mut()
                .map(|local| &mut local.local),
        )
        .chain(
            function
                .debug
                .lexical_scopes
                .iter_mut()
                .filter_map(|scope| scope.local.as_mut()),
        );
    for local in locals {
        work.charge(1)?;
        *local = remap[local.index()].expect("protected local home");
    }
    Ok(remap)
}

struct Rename<'a> {
    homes: &'a [Option<Home>],
    parameters: &'a [Vec<(usize, MirValue)>],
    remap: &'a [Option<LocalId>],
    current: Vec<Option<MirValue>>,
    undo: Vec<(usize, Option<MirValue>)>,
}

enum Visit {
    Enter(BlockId),
    Exit(usize),
}

fn rename(
    function: &mut MirFunction,
    tree: &BlockDominance,
    homes: &[Option<Home>],
    parameters: &[Vec<(usize, MirValue)>],
    remap: &[Option<LocalId>],
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    work.charge(homes.len())?;
    let mut state = Rename {
        homes,
        parameters,
        remap,
        current: vec![None; homes.len()],
        undo: Vec::new(),
    };
    let mut pending = vec![Visit::Enter(function.entry)];
    while let Some(visit) = pending.pop() {
        work.charge(1)?;
        match visit {
            Visit::Enter(id) => {
                let mark = state.undo.len();
                state.visit(function, id, work)?;
                pending.push(Visit::Exit(mark));
                for &child in tree.children(id).iter().rev() {
                    work.charge(1)?;
                    pending.push(Visit::Enter(child));
                }
            }
            Visit::Exit(mark) => {
                while state.undo.len() > mark {
                    work.charge(1)?;
                    let (local, previous) = state.undo.pop().expect("scoped reaching value");
                    state.current[local] = previous;
                }
            }
        }
    }
    for (index, block) in function.blocks.iter_mut().enumerate() {
        work.charge(1)?;
        if !reachable(tree, function.entry, BlockId::new(index)) {
            for instruction in &mut block.instructions {
                work.charge(1)?;
                if let Instruction::LoadLocal { local, .. }
                | Instruction::StoreLocal { local, .. } = instruction
                {
                    *local = remap[local.index()].expect("unreachable accesses keep their home");
                }
            }
        }
    }
    Ok(())
}

impl Rename<'_> {
    fn set(&mut self, index: usize, value: MirValue) {
        self.undo.push((index, self.current[index].replace(value)));
    }

    fn visit(
        &mut self,
        function: &mut MirFunction,
        id: BlockId,
        work: &mut Work<'_>,
    ) -> Result<(), MirVerificationError> {
        for &(local, parameter) in &self.parameters[id.index()] {
            work.charge(1)?;
            self.set(local, parameter);
        }
        let block = &mut function.blocks[id.index()];
        let mut retained = 0;
        for index in 0..block.instructions.len() {
            work.charge(1)?;
            match &mut block.instructions[index] {
                Instruction::LoadLocal { dst, local } => {
                    if let Some(new) = self.remap[local.index()] {
                        *local = new;
                    } else {
                        let src = self.current[local.index()].expect("definitely initialized load");
                        // Retain the existing SSA definition and source observation.
                        block.instructions[index] = Instruction::Move { dst: *dst, src };
                    }
                }
                Instruction::StoreLocal { local, src } => {
                    let original = local.index();
                    if let Some(new) = self.remap[original] {
                        *local = new;
                    } else if block.instruction_spans[index] == Span::default() {
                        self.set(original, *src);
                        continue;
                    } else {
                        let dst = new_temp(
                            function.id,
                            &mut function.temps,
                            &mut function.semantic.registers,
                            &self.homes[original].as_ref().expect("promoted home").ty,
                        )?;
                        self.set(original, dst);
                        block.instructions[index] = Instruction::Move { dst, src: *src };
                    }
                }
                _ => {}
            }
            if index != retained {
                work.charge(6)?;
                block.instructions.swap(retained, index);
                block.instruction_spans.swap(retained, index);
                block.instruction_scopes.swap(retained, index);
            }
            retained += 1;
        }
        truncate(block, retained, work)?;
        let term = block.terminator.as_ref().expect("checked terminator");
        for (ordinal, target) in term.successors().into_iter().enumerate() {
            work.charge(1)?;
            for &(local, _) in &self.parameters[target.index()] {
                work.charge(1)?;
                let src = self.current[local].expect("definitely initialized edge");
                block.edge_arguments[ordinal].push(src);
            }
        }
        Ok(())
    }
}

fn truncate(
    block: &mut BasicBlock,
    retained: usize,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    while block.instructions.len() > retained {
        let end = block.instructions.len().saturating_sub(256).max(retained);
        work.charge(3 * (block.instructions.len() - end))?;
        block.instructions.truncate(end);
        block.instruction_spans.truncate(end);
        block.instruction_scopes.truncate(end);
    }
    Ok(())
}

fn error(function: InstanceId, block: Option<BlockId>, kind: Error) -> MirVerificationError {
    MirVerificationError {
        function: Some(function),
        block,
        instruction: None,
        span: None,
        kind,
    }
}
