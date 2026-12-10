//! Elide a constructor only when all uses are projections in its barrier-free region.
use super::{memory_barrier, same_type};
use crate::{
    function::{MirFunction, MirModule},
    instruction::{Constant, Instruction, MirValue, Terminator},
    passes::{PassStatistics, Work, compaction, dead::RemovalPlan},
    verify::MirVerificationError,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    abi::representation::builtin_representation,
    layout::{EnumVariantLayout, StructFieldLayout},
    slots::SemanticSlots,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::collections::{BTreeMap, HashMap};

type LayoutKey<'a> = (&'a DefinitionId, &'a [Ty]);
type Point = (usize, usize);
type Projections = BTreeMap<Point, Vec<(Point, Instruction)>>;

#[derive(Default)]
struct Layouts<'a> {
    enums: HashMap<LayoutKey<'a>, &'a [EnumVariantLayout]>,
    structs: HashMap<LayoutKey<'a>, &'a [StructFieldLayout]>,
}

enum Constructor<'a> {
    Enum {
        owner: &'a NominalTy,
        variant: usize,
        fields: &'a [MirValue],
    },
    Struct {
        owner: &'a NominalTy,
        fields: Vec<Option<MirValue>>,
    },
}

pub(super) fn apply(
    module: &mut MirModule,
    statistics: &mut PassStatistics,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    if module.enumerations.is_empty() && module.structures.is_empty() {
        return Ok(());
    }
    let mut layouts = Layouts::default();
    for layout in &module.enumerations {
        work.charge(1)?;
        layouts
            .enums
            .entry((&layout.declaration, &layout.arguments))
            .or_insert(&layout.variants);
    }
    for layout in &module.structures {
        work.charge(1)?;
        layouts
            .structs
            .entry((&layout.declaration, &layout.arguments))
            .or_insert(&layout.fields);
    }
    let mut removals = RemovalPlan::default();
    for (function_index, function) in module.functions.iter_mut().enumerate() {
        let proposed = find_projections(function, &layouts, work)?;
        if proposed.is_empty() {
            continue;
        }
        let uses = count_uses(function, work)?;
        // Compaction takes descending instruction order within each block.
        for ((block, position), projections) in proposed.into_iter().rev() {
            work.charge(1)?;
            let value = function.blocks[block].instructions[position]
                .output()
                .expect("constructor");
            if uses[value.temp.index()] != projections.len() {
                continue;
            }
            for ((block, position), replacement) in projections {
                work.charge(1)?;
                if matches!(replacement, Instruction::LoadConst { .. }) {
                    statistics.constants_folded += 1;
                }
                function.blocks[block].instructions[position] = replacement;
            }
            let block_data = &function.blocks[block];
            let span = block_data.instruction_spans[position];
            let next_is_same_stop = block_data.instruction_spans.get(position + 1) == Some(&span)
                && block_data.instruction_scopes.get(position + 1)
                    == Some(&block_data.instruction_scopes[position]);
            if !function.debug.observes_statement(span) || next_is_same_stop {
                removals
                    .instructions
                    .push((function_index, block, position));
            }
        }
    }
    compaction::apply(module, &removals, work)?;
    statistics.dead_operations_removed += removals.len();
    Ok(())
}

fn find_projections(
    function: &MirFunction,
    layouts: &Layouts<'_>,
    work: &mut Work<'_>,
) -> Result<Projections, MirVerificationError> {
    let mut projections = Projections::new();
    work.charge(function.blocks.len())?;
    let mut incoming = vec![0; function.blocks.len()];
    for block in &function.blocks {
        work.charge(1)?;
        for target in block.terminator.iter().flat_map(Terminator::successors) {
            work.charge(1)?;
            incoming[target.index()] += 1;
        }
    }
    work.charge(function.blocks.len())?;
    let entry = function.entry.index();
    let mut seen = vec![false; function.blocks.len()];
    let mut pending = vec![(entry, (entry, 0))];
    seen[entry] = true;
    let mut constructors = HashMap::new();
    while let Some((block, mut region)) = pending.pop() {
        work.charge(1)?;
        let body = &function.blocks[block];
        for (position, instruction) in body.instructions.iter().enumerate() {
            work.charge(1)?;
            let point = (block, position);
            match instruction {
                Instruction::MakeEnum { dst, .. } | Instruction::MakeStruct { dst, .. } => {
                    if let Some(constructor) =
                        admit(instruction, &function.semantic, layouts, work)?
                    {
                        constructors.insert(dst.temp, (point, region, constructor));
                    }
                }
                Instruction::TestEnumVariant { value: base, .. }
                | Instruction::ReadEnumPayload { value: base, .. }
                | Instruction::ReadAggregateField { base, .. } => {
                    // A reachable SSA use is dominated by its definition, so
                    // sibling branches sharing a region cannot read each other's constructors.
                    if let Some(&(origin, available, ref constructor)) =
                        constructors.get(&base.temp)
                        && available == region
                        && let Some(replacement) =
                            constructor.project(instruction, &function.semantic)
                    {
                        projections
                            .entry(origin)
                            .or_default()
                            .push((point, replacement));
                    }
                }
                _ if memory_barrier(instruction) => region = (block, position + 1),
                _ => {}
            }
        }
        for target in body.terminator.iter().flat_map(Terminator::successors) {
            work.charge(1)?;
            let target = target.index();
            if !seen[target] {
                seen[target] = true;
                // No fact crosses a join or loop header. A unique incoming edge
                // extends the same region, including a match's variant arm.
                let region = if incoming[target] == 1 {
                    region
                } else {
                    (target, 0)
                };
                pending.push((target, region));
            }
        }
    }
    Ok(projections)
}

fn admit<'a>(
    instruction: &'a Instruction,
    semantic: &SemanticSlots,
    layouts: &Layouts<'_>,
    work: &mut Work<'_>,
) -> Result<Option<Constructor<'a>>, MirVerificationError> {
    match instruction {
        Instruction::MakeEnum {
            enumeration,
            variant,
            fields,
            ..
        } => {
            let Some(layout) = layouts
                .enums
                .get(&(&enumeration.declaration, enumeration.arguments.as_slice()))
                .and_then(|variants| variants.get(*variant))
            else {
                return Ok(None);
            };
            // Failure variants capture an error origin and are not eligible.
            if layout.reports_failure || fields.len() != layout.payload.len() {
                return Ok(None);
            }
            for (value, ty) in fields.iter().zip(&layout.payload) {
                work.charge(1)?;
                if !admitted_scalar(semantic, *value, ty) {
                    return Ok(None);
                }
            }
            Ok(Some(Constructor::Enum {
                owner: enumeration,
                variant: *variant,
                fields,
            }))
        }
        Instruction::MakeStruct {
            structure, fields, ..
        } => {
            let Some(layout) = layouts
                .structs
                .get(&(&structure.declaration, structure.arguments.as_slice()))
            else {
                return Ok(None);
            };
            if fields.len() != layout.len() {
                return Ok(None);
            }
            work.charge(fields.len())?;
            let mut initialized = vec![None; fields.len()];
            for field in fields {
                work.charge(1)?;
                let Some(target) = layout.get(field.slot) else {
                    return Ok(None);
                };
                if initialized[field.slot].is_some()
                    || !admitted_scalar(semantic, field.value, &target.ty)
                {
                    return Ok(None);
                }
                initialized[field.slot] = Some(field.value);
            }
            Ok(Some(Constructor::Struct {
                owner: structure,
                fields: initialized,
            }))
        }
        _ => Ok(None),
    }
}

fn admitted_scalar(semantic: &SemanticSlots, value: MirValue, ty: &Ty) -> bool {
    let TyKind::Builtin(builtin) = ty.kind() else {
        return false;
    };
    // Every input, even an unprojected field, must already satisfy runtime
    // admission. No managed, host or narrow-integer checks are elided.
    matches!(
        builtin,
        BuiltinType::Unit
            | BuiltinType::Bool
            | BuiltinType::I32
            | BuiltinType::I64
            | BuiltinType::U64
            | BuiltinType::F32
            | BuiltinType::F64
            | BuiltinType::Char
    ) && value.ty == builtin_representation(*builtin)
        && semantic.registers.get(&value.temp.index()) == Some(ty)
}

impl Constructor<'_> {
    fn project(&self, projection: &Instruction, semantic: &SemanticSlots) -> Option<Instruction> {
        let (dst, src) = match (self, projection) {
            (
                Self::Enum { owner, variant, .. },
                Instruction::TestEnumVariant {
                    dst,
                    enumeration,
                    variant: expected,
                    ..
                },
            ) if *owner == enumeration => {
                return Some(Instruction::LoadConst {
                    dst: *dst,
                    constant: Constant::Bool(variant == expected),
                });
            }
            (
                Self::Enum {
                    owner,
                    variant,
                    fields,
                },
                Instruction::ReadEnumPayload {
                    dst,
                    enumeration,
                    variant: expected,
                    index,
                    ..
                },
            ) if *owner == enumeration && variant == expected => (*dst, *fields.get(*index)?),
            (
                Self::Struct { owner, fields },
                Instruction::ReadAggregateField { dst, field, .. },
            ) if *owner == &field.owner => (*dst, (*fields.get(field.slot)?)?),
            _ => return None,
        };
        same_type(semantic, dst, src).then_some(Instruction::Move { dst, src })
    }
}

fn count_uses(
    function: &MirFunction,
    work: &mut Work<'_>,
) -> Result<Vec<usize>, MirVerificationError> {
    work.charge(function.temps.len())?;
    let mut uses = vec![0; function.temps.len()];
    for block in &function.blocks {
        work.charge(1)?;
        for instruction in &block.instructions {
            let inputs = instruction.inputs();
            work.charge(1 + inputs.len())?;
            for input in inputs {
                uses[input.temp.index()] += 1;
            }
        }
        if let Some(input) = block.terminator.as_ref().and_then(Terminator::input) {
            work.charge(1)?;
            uses[input.temp.index()] += 1;
        }
        for input in block.edge_arguments.iter().flatten() {
            work.charge(1)?;
            uses[input.temp.index()] += 1;
        }
    }
    Ok(uses)
}
