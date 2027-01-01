//! Forward memory reads while their contents are unchanged.
use super::{PassStatistics, Work, compaction, constants};
use crate::{
    function::{BasicBlock, MirFunction, dominance::BlockDominance},
    ids::TempId,
    instruction::{AggregateFieldRef, Constant, Instruction, MirValue, Reuse, Terminator},
    verify::MirVerificationError,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
    slots::SemanticSlots,
};
use kagari_types::ty::Ty;
use std::{collections::HashMap, slice};

mod constructors;

#[cfg(test)]
mod tests;

type LayoutKey<'a> = (&'a DefinitionId, &'a [Ty]);

#[derive(Default)]
pub(super) struct Layouts<'a> {
    enums: HashMap<LayoutKey<'a>, &'a [EnumVariantLayout]>,
    structs: HashMap<LayoutKey<'a>, (usize, &'a [StructFieldLayout])>,
}

impl<'a> Layouts<'a> {
    pub(super) fn new(
        structures: &'a [StructLayout],
        enumerations: &'a [EnumLayout],
        work: &mut Work<'_>,
    ) -> Result<Self, MirVerificationError> {
        let mut layouts = Layouts::default();
        for layout in enumerations {
            work.check()?;
            layouts
                .enums
                .entry((&layout.declaration, &layout.arguments))
                .or_insert(&layout.variants);
        }
        for (index, layout) in structures.iter().enumerate() {
            work.check()?;
            layouts
                .structs
                .entry((&layout.declaration, &layout.arguments))
                .or_insert((index, &layout.fields));
        }
        Ok(layouts)
    }

    pub(super) fn stable(&self, field: &AggregateFieldRef) -> bool {
        self.field(field).is_some_and(|(_, layout)| !layout.mutable)
    }

    fn field(&self, field: &AggregateFieldRef) -> Option<(Location, &StructFieldLayout)> {
        let (owner, fields) = self
            .structs
            .get(&(&field.owner.declaration, field.owner.arguments.as_slice()))?;
        Some((Location::Field(*owner, field.slot), fields.get(field.slot)?))
    }
}

/// Rewrite previously verified SSA. Reverify before publishing the result, and
/// discard the edited module if work accounting or cancellation fails.
/// Return dominance only when the snapshot still describes the final CFG.
pub(super) fn apply(
    function: &mut MirFunction,
    layouts: &Layouts<'_>,
    statistics: &mut PassStatistics,
    work: &mut Work<'_>,
) -> Result<Option<BlockDominance>, MirVerificationError> {
    let functions = slice::from_mut(function);
    // Edits preserve instruction positions until constructor compaction.
    let removals = constructors::apply(functions, layouts, statistics, work)?;
    // Retire old projection definitions before visiting the new parameters.
    compaction::apply(functions, &removals, work)?;
    statistics.dead_operations_removed += removals.len();
    forward(function, layouts, statistics, work)
}

// Stores kill a whole alias class, never just the syntactic receiver. The field
// owner is the concrete layout index, including the declaration's type arguments.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Location {
    Field(usize, usize),
    Elements,
    Cells,
}

type Inputs = (TempId, Option<TempId>);
type Available = HashMap<Location, HashMap<Inputs, MirValue>>;
type Snapshot = HashMap<(Location, Inputs), MirValue>;

// Bound propagation and intersection work per edge, not the set of reads
// eligible inside a block. Never pick a subset based on hash iteration order.
const MAX_EDGE_FACTS: usize = 32;

fn snapshot(available: Available, work: &mut Work<'_>) -> Result<Snapshot, MirVerificationError> {
    work.check()?;
    let count = available.values().map(HashMap::len).sum::<usize>();
    if count > MAX_EDGE_FACTS {
        return Ok(Snapshot::new());
    }
    work.check()?;
    let mut snapshot = Snapshot::with_capacity(count);
    for (location, values) in available {
        for (inputs, leader) in values {
            snapshot.insert((location, inputs), leader);
        }
    }
    Ok(snapshot)
}

fn forward(
    function: &mut MirFunction,
    layouts: &Layouts<'_>,
    statistics: &mut PassStatistics,
    work: &mut Work<'_>,
) -> Result<Option<BlockDominance>, MirVerificationError> {
    if function.blocks.len() == 1 {
        forward_loads(
            &mut function.blocks[0],
            &function.semantic,
            layouts,
            &mut Available::new(),
            work,
        )?;
        return Ok(None);
    }
    let cfg = BlockDominance::compute(function.entry, &function.blocks, || work.check())?;
    work.check()?;
    let mut outgoing = vec![Snapshot::new(); function.blocks.len()];
    let mut branches = HashMap::<_, (MirValue, bool)>::new();
    for &id in cfg.rpo() {
        let mut available = Available::new();
        // An unprocessed predecessor (including any backedge) contributes no
        // facts. Never use an optimistic loop invariant while editing the MIR.
        if id != function.entry
            && let Some(((first, _), rest)) = cfg.predecessors(id).split_first()
        {
            for (&key, &leader) in &outgoing[first.index()] {
                work.check()?;
                if rest
                    .iter()
                    .all(|(pred, _)| outgoing[pred.index()].get(&key) == Some(&leader))
                {
                    let (location, inputs) = key;
                    available
                        .entry(location)
                        .or_default()
                        .insert(inputs, leader);
                }
            }
        }
        forward_loads(
            &mut function.blocks[id.index()],
            &function.semantic,
            layouts,
            &mut available,
            work,
        )?;
        outgoing[id.index()] = snapshot(available, work)?;
        let block = &function.blocks[id.index()];
        if id == function.entry
            || !matches!(
                block.instructions.as_slice(),
                [Instruction::TestEnumVariant { .. }]
            )
        {
            continue;
        }
        // A proved inner mismatch can remove the last competing edge
        // into an enclosing match. Skip only edges already selected out.
        // Unprocessed backedges still count. This proof substitutes a
        // constant and cannot introduce a non-dominating SSA use.
        let predecessors = cfg.predecessors(id);
        work.check()?;
        let mut possible = predecessors.iter().filter(|(parent, arm)| {
            branches
                .get(parent)
                .is_none_or(|(_, value)| *arm == usize::from(!value))
        });
        if let Some(&(parent, arm)) = possible.next()
            && possible.next().is_none()
            && let Some(proof) = implied_test(&function.blocks[parent.index()], arm, block, layouts)
        {
            branches.insert(id, proof);
        }
    }
    if branches.is_empty() {
        return Ok(Some(cfg));
    }
    // Selecting an arm invalidates edge ordinals even for same-target branches.
    for (id, (dst, value)) in branches {
        work.check()?;
        let block = &mut function.blocks[id.index()];
        block.instructions[0] = Instruction::LoadConst {
            dst,
            constant: Constant::Bool(value),
        };
        constants::select_arm(block, value);
        statistics.constants_folded += 1;
        statistics.branches_simplified += 1;
    }
    Ok(None)
}

// An exhaustive two-way match often tests the other variant on the
// first test's false edge. Only a unique incoming edge proves this,
// and the first test still validates the receiver at the original PC.
fn implied_test(
    parent: &BasicBlock,
    arm: usize,
    block: &BasicBlock,
    layouts: &Layouts<'_>,
) -> Option<(MirValue, bool)> {
    let [
        Instruction::TestEnumVariant {
            dst,
            value,
            enumeration,
            variant,
        },
    ] = block.instructions.as_slice()
    else {
        return None;
    };
    let Instruction::TestEnumVariant {
        dst: previous,
        value: receiver,
        variant: tested,
        ..
    } = parent.instructions.last()?
    else {
        return None;
    };
    if receiver != value
        || !matches!(parent.terminator, Some(Terminator::Branch {cond,..}) if cond == *previous)
        || !matches!(block.terminator, Some(Terminator::Branch {cond,..}) if cond == *dst)
    {
        return None;
    }
    if arm == 0 {
        return Some((*dst, tested == variant));
    }
    if variant == tested {
        return Some((*dst, false));
    }
    let variants = layouts
        .enums
        .get(&(&enumeration.declaration, enumeration.arguments.as_slice()))?;
    (variants.len() == 2).then_some((*dst, true))
}

fn forward_loads(
    block: &mut BasicBlock,
    semantic: &SemanticSlots,
    layouts: &Layouts<'_>,
    available: &mut Available,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    work.check()?;
    for instruction in &mut block.instructions {
        work.check()?;
        let legality = instruction.legality();
        if legality.reuse != Reuse::Read {
            record_effect(instruction, layouts, available);
            continue;
        }
        // Successful execution is a stronger premise than deadness. Neither
        // the first check nor its source position may be removed or hoisted.
        debug_assert!(!legality.delete_if_unused && !legality.speculate);
        let Some((location, inputs, dst)) = expression(instruction, layouts) else {
            continue;
        };
        let src = *available
            .entry(location)
            .or_default()
            .entry(inputs)
            .or_insert(dst);
        if src != dst && same_type(semantic, dst, src) {
            work.check()?;
            *instruction = Instruction::Move { dst, src };
        }
    }
    Ok(())
}

fn expression(
    instruction: &Instruction,
    layouts: &Layouts<'_>,
) -> Option<(Location, Inputs, MirValue)> {
    Some(match *instruction {
        Instruction::ReadAggregateField {
            dst,
            base,
            ref field,
        } => (layouts.field(field)?.0, (base.temp, None), dst),
        Instruction::ReadAggregateIndex { dst, base, index } => {
            (Location::Elements, (base.temp, Some(index.temp)), dst)
        }
        Instruction::ReadCell { dst, cell } => (Location::Cells, (cell.temp, None), dst),
        _ => return None,
    })
}

fn record_effect(instruction: &Instruction, layouts: &Layouts<'_>, available: &mut Available) {
    let (location, inputs, value) = match *instruction {
        Instruction::WriteAggregateField {
            base,
            ref field,
            value,
        } => {
            let Some((location, _)) = layouts.field(field).filter(|(_, layout)| layout.mutable)
            else {
                *available = Available::new();
                return;
            };
            (location, (base.temp, None), value)
        }
        Instruction::WriteAggregateIndex { base, index, value } => {
            (Location::Elements, (base.temp, Some(index.temp)), value)
        }
        Instruction::WriteCell { cell, value } => (Location::Cells, (cell.temp, None), value),
        _ => {
            // Even a static read can run an initializer.
            if !available.is_empty() && memory_barrier(instruction) {
                *available = Available::new();
            }
            return;
        }
    };
    // Only normal continuation sees the committed value. Discard all
    // aliases first, then seed the same key used by an exact reread.
    let reads = available.entry(location).or_default();
    if reads.len() <= 1 {
        reads.clear();
    } else {
        *reads = HashMap::new();
    }
    reads.insert(inputs, value);
}

fn same_type(semantic: &SemanticSlots, a: MirValue, b: MirValue) -> bool {
    a.ty == b.ty
        && semantic.registers.get(&a.temp.index()) == semantic.registers.get(&b.temp.index())
}

fn memory_barrier(instruction: &Instruction) -> bool {
    let effects = instruction.effects();
    matches!(instruction, Instruction::Call { .. })
        || effects.calls
        || effects.may_suspend
        || effects.writes_aggregate
        || effects.writes_path
        || effects.reads_module
        || effects.writes_module
}
