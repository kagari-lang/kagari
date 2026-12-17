//! Replace private fields with SSA locals, fold private projections and
//! reuse an existing enum value when returning its unchanged payload.
mod joins;
mod private;
use self::joins::Inputs;
use super::{Layouts, memory_barrier, same_type};
use crate::{
    function::{BasicBlock, MirFunction},
    ids::TempId,
    instruction::{Constant, Instruction, MirValue, Terminator},
    passes::{PassStatistics, Work, constants, dead::RemovalPlan},
    verify::MirVerificationError,
};
use kagari_exec::{
    abi::representation::{
        ValueType, builtin_representation, opaque_storage_reference, semantic_representation,
    },
    slots::SemanticSlots,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

type Point = (usize, usize);
type Direct = BTreeMap<Point, Vec<(Point, Instruction)>>;

#[derive(Default)]
struct Projections {
    direct: Direct,
    joins: Vec<joins::Split>,
    uses: Vec<usize>,
}

// A single incoming edge inherits availability. A join starts a new
// region and may separately prove the sources of an aggregate parameter.
// Managed components must also stay within one allocation interval.
#[derive(Clone, Copy)]
struct Region {
    start: Point,
    latest: Option<TempId>,
}

impl Region {
    fn new(block: usize, position: usize) -> Self {
        Self {
            start: (block, position),
            latest: None,
        }
    }
}

struct Source<'a> {
    origin: Point,
    region: Point,
    value: Constructor<'a>,
}

enum Constructor<'a> {
    Indexed(&'a [MirValue]),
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
    functions: &mut [MirFunction],
    layouts: &Layouts<'_>,
    statistics: &mut PassStatistics,
    work: &mut Work<'_>,
) -> Result<RemovalPlan, MirVerificationError> {
    private::promote(functions, layouts, work)?;
    let mut removals = RemovalPlan::default();
    for (function_index, function) in functions.iter_mut().enumerate() {
        work.charge(1)?;
        if !function.effects.allocates {
            continue;
        }
        let Projections {
            direct,
            joins,
            uses,
        } = find_projections(function, layouts, work)?;
        if direct.is_empty() && joins.is_empty() {
            continue;
        }
        let mut remove = BTreeSet::new();
        if !joins.is_empty() {
            let edits = joins::commit(function, joins, &mut remove, work)?;
            removals.blocks.push((function_index, edits));
        }
        for ((block, position), projections) in direct {
            work.charge(1)?;
            let value = function.blocks[block].instructions[position]
                .output()
                .expect("constructor");
            if uses[value.temp.index()] != projections.len() {
                continue;
            }
            for ((block, position), replacement) in projections {
                work.charge(1)?;
                replace(
                    &mut function.blocks[block],
                    position,
                    replacement,
                    statistics,
                );
            }
            if removable(function, (block, position)) {
                remove.insert((block, position));
            }
        }
        // Compaction takes descending instruction order within each block.
        for (block, position) in remove.into_iter().rev() {
            work.charge(1)?;
            removals
                .instructions
                .push((function_index, block, position));
        }
    }
    Ok(removals)
}

fn removable(function: &MirFunction, (block, position): Point) -> bool {
    let body = &function.blocks[block];
    let span = body.instruction_spans[position];
    !function.debug.observes_statement(span)
        || (body.instruction_spans.get(position + 1) == Some(&span)
            && body.instruction_scopes.get(position + 1)
                == Some(&body.instruction_scopes[position]))
}

fn replace(
    block: &mut BasicBlock,
    position: usize,
    replacement: Instruction,
    statistics: &mut PassStatistics,
) {
    if let Instruction::LoadConst {
        dst,
        constant: Constant::Bool(value),
    } = replacement
    {
        statistics.constants_folded += 1;
        if matches!(block.terminator, Some(Terminator::Branch {cond, ..}) if cond == dst) {
            constants::select_arm(block, value);
            statistics.branches_simplified += 1;
        }
    }
    block.instructions[position] = replacement;
}

fn find_projections(
    function: &mut MirFunction,
    layouts: &Layouts<'_>,
    work: &mut Work<'_>,
) -> Result<Projections, MirVerificationError> {
    let mut projections = Projections::default();
    let mut joins = Inputs::default();
    work.charge(function.blocks.len())?;
    let mut incoming = vec![0; function.blocks.len()];
    let returns_enum = !function.effects.may_suspend
        && matches!(
            function.semantic.result.as_ref().map(Ty::kind),
            Some(TyKind::Enum(_))
        );
    for block in &mut function.blocks {
        work.charge(1)?;
        // Rewrite before counting uses. An original constructor now consumed
        // by the return must not be removed as a private projection source.
        if returns_enum && let Some(Terminator::Return(Some(result))) = block.terminator {
            reuse_enum_return(block, result, &function.semantic, work)?;
        }
        for target in block.terminator.iter().flat_map(Terminator::successors) {
            work.charge(1)?;
            incoming[target.index()] += 1;
        }
    }
    work.charge(function.blocks.len())?;
    let entry = function.entry.index();
    let mut seen = vec![false; function.blocks.len()];
    let mut pending = vec![(entry, Region::new(entry, 0))];
    seen[entry] = true;
    let mut constructors = HashMap::new();
    // Passes have changed program points since verification. Retain direct
    // index definitions in the same traversal as candidate discovery.
    let mut indices = HashMap::new();
    while let Some((block, mut region)) = pending.pop() {
        work.charge(1)?;
        let body = &function.blocks[block];
        for (position, instruction) in body.instructions.iter().enumerate() {
            work.charge(1)?;
            let point = (block, position);
            if instruction.effects().allocates {
                region.latest = instruction.output().map(|value| value.temp);
            }
            match instruction {
                Instruction::LoadConst { dst, constant } => {
                    if let Some(index) = constant.aggregate_index() {
                        indices.insert(dst.temp, index);
                    }
                }
                Instruction::MakeArray { dst, .. }
                | Instruction::MakeTuple { dst, .. }
                | Instruction::MakeEnum { dst, .. }
                | Instruction::MakeStruct { dst, .. } => {
                    if let Some(constructor) = admit(
                        instruction,
                        &function.semantic,
                        layouts,
                        if function.effects.may_suspend {
                            admitted_scalar
                        } else if matches!(instruction, Instruction::MakeArray { .. }) {
                            admitted_storage_input
                        } else {
                            admitted_component
                        },
                        work,
                    )? {
                        constructors.insert(
                            dst.temp,
                            Source {
                                origin: point,
                                region: region.start,
                                value: constructor,
                            },
                        );
                    }
                }
                Instruction::ReadAggregateIndex { base, .. }
                | Instruction::TestEnumVariant { value: base, .. }
                | Instruction::ReadEnumPayload { value: base, .. }
                | Instruction::ReadAggregateField { base, .. } => {
                    if let Some(source) = constructors.get(&base.temp) {
                        if source.region == region.start
                            && let Some(replacement) =
                                source
                                    .value
                                    .project(instruction, &function.semantic, &indices)
                            && (region.latest == Some(base.temp)
                                || replacement.output().expect("projection").ty
                                    != ValueType::HeapObject)
                        {
                            projections
                                .direct
                                .entry(source.origin)
                                .or_default()
                                .push((point, replacement));
                        }
                    } else if region.start.1 == 0
                        && region.latest.is_none()
                        && incoming[region.start.0] > 1
                    {
                        joins.project(region.start.0, base.temp, point);
                    }
                }
                _ if memory_barrier(instruction) => region = Region::new(block, position + 1),
                _ => {}
            }
        }
        for (ordinal, target) in body
            .terminator
            .iter()
            .flat_map(Terminator::successors)
            .enumerate()
        {
            work.charge(1)?;
            let target = target.index();
            let single = incoming[target] == 1;
            if !single
                && !body.edge_arguments[ordinal].is_empty()
                && let Some(source) = region.latest
                && constructors.contains_key(&source)
            {
                joins.edge(block, ordinal, target, source);
            }
            if !seen[target] {
                seen[target] = true;
                pending.push((
                    target,
                    if single {
                        region
                    } else {
                        Region::new(target, 0)
                    },
                ));
            }
        }
    }
    if !projections.direct.is_empty() || joins.has_candidates() {
        projections.uses = count_uses(function, work)?;
        projections.joins = joins.resolve(
            function,
            &constructors,
            &indices,
            &incoming,
            &projections.uses,
            work,
        )?;
    }
    Ok(projections)
}

// A successful read proves the variant. The payload slot is immutable even
// when the referenced object changes. Keep the read and every intervening
// effect, and never extend a root across a call, allocation or suspension.
fn reuse_enum_return(
    block: &mut BasicBlock,
    result: MirValue,
    semantic: &SemanticSlots,
    work: &mut Work<'_>,
) -> Result<(), MirVerificationError> {
    let mut rebuild = None;
    for (position, op) in block.instructions.iter().enumerate().rev() {
        work.charge(1)?;
        if let Instruction::MakeEnum {
            dst,
            variant,
            fields,
            ..
        } = op
            && *dst == result
        {
            let [field] = fields.as_slice() else { break };
            let Some(ty) = semantic.registers.get(&field.temp.index()) else {
                break;
            };
            if !admitted_component(semantic, *field, ty) {
                break;
            }
            rebuild = Some((position, *field, *variant));
            continue;
        }
        let effects = op.effects();
        if effects.allocates
            || effects.calls
            || effects.may_suspend
            || matches!(op, Instruction::Call { .. })
        {
            break;
        }
        if let Some((site, field, tag)) = rebuild {
            if let Instruction::ReadEnumPayload {
                dst,
                value,
                variant,
                index: 0,
                ..
            } = *op
                && dst == field
                && variant == tag
                && same_type(semantic, value, result)
            {
                block.instructions[site] = Instruction::Move {
                    dst: result,
                    src: value,
                };
                break;
            }
        } else {
            // A direct return has no successor. Reject any other use of the
            // rebuilt value before it leaves this block.
            let inputs = op.inputs();
            work.charge(inputs.len())?;
            if inputs.contains(&result) {
                break;
            }
        }
    }
    Ok(())
}

fn admit<'a>(
    instruction: &'a Instruction,
    semantic: &SemanticSlots,
    layouts: &Layouts<'_>,
    field_ok: impl Fn(&SemanticSlots, MirValue, &Ty) -> bool,
    work: &mut Work<'_>,
) -> Result<Option<Constructor<'a>>, MirVerificationError> {
    match instruction {
        Instruction::MakeArray {
            element, elements, ..
        } => {
            // All initializers must already satisfy storage admission, even
            // when only a single slot is read. Each projection checks the
            // actual literal length, independently on every incoming edge.
            for &input in elements {
                work.charge(1)?;
                if !field_ok(semantic, input, element) {
                    return Ok(None);
                }
            }
            Ok(Some(Constructor::Indexed(elements)))
        }
        Instruction::MakeTuple { dst, elements } => {
            let Some(TyKind::Tuple(types)) =
                semantic.registers.get(&dst.temp.index()).map(Ty::kind)
            else {
                return Ok(None);
            };
            work.charge(elements.len())?;
            Ok((elements.len() == types.len()
                && elements
                    .iter()
                    .zip(types)
                    .all(|(v, ty)| field_ok(semantic, *v, ty)))
            .then_some(Constructor::Indexed(elements)))
        }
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
            if fields.len() != layout.payload.len() {
                return Ok(None);
            }
            for (value, ty) in fields.iter().zip(&layout.payload) {
                work.charge(1)?;
                if !field_ok(semantic, *value, ty) {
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
            let Some((_, layout)) = layouts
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
                if initialized[field.slot].is_some() || !field_ok(semantic, field.value, &target.ty)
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

// All storage inputs, including unprojected ones, must pass storage
// admission. Forward a reference itself, never a mutable referent.
fn admitted_storage_input(semantic: &SemanticSlots, value: MirValue, ty: &Ty) -> bool {
    admitted_scalar(semantic, value, ty)
        || (opaque_storage_reference(ty)
            && value.ty == semantic_representation(ty)
            && semantic.registers.get(&value.temp.index()) == Some(ty))
}

// The same ordinary object and array references are safe both for a
// projected component and for a returned, unchanged enum payload.
fn admitted_component(semantic: &SemanticSlots, value: MirValue, ty: &Ty) -> bool {
    match ty.kind() {
        TyKind::Struct(_) | TyKind::Array(_) => admitted_storage_input(semantic, value, ty),
        _ => admitted_scalar(semantic, value, ty),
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
    fn project(
        &self,
        projection: &Instruction,
        semantic: &SemanticSlots,
        indices: &HashMap<TempId, usize>,
    ) -> Option<Instruction> {
        let (dst, src) = match (self, projection) {
            (Self::Indexed(fields), Instruction::ReadAggregateIndex { dst, index, .. }) => {
                (*dst, *fields.get(*indices.get(&index.temp)?)?)
            }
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
