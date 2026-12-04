//! Exact indexed evidence for reloads with ambiguous named local bodies.
use crate::{
    instruction::{BytecodeInstruction, CallTarget, ConstructionTarget, FieldRef, Slot},
    module::{
        BytecodeFunction, BytecodeInstructionBuffer, BytecodeModule, BytecodeModuleSlotBuffer,
        BytecodeSemanticSlots, ConstantPool, FunctionRecord, FunctionTable, InterfaceMethodSlot,
        InterfaceParentRecord, InterfaceResultAdapter, InterfaceTableRecord, InterfaceViewRecord,
        PathTable, TypeLayoutBuffer,
    },
};
use kagari_abi::representation::ValueType;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_contract::{
    decode_limits::MAX_TABLE_RECORDS,
    ids::FunctionRef,
    layout::{EnumLayout, StructLayout},
    native_import::NativeImport,
    types::{
        ConcreteFunctionIdentity,
        named::correspondence::normalization::{DefinitionNormalization, NormalizeDefinitions},
    },
};

/// Comparison input only. It cannot be converted into bytecode or admitted for execution.
#[derive(Clone)]
pub struct IndexedEvidence {
    operands: Operands,
    bodies: Vec<Body>,
}

#[derive(Clone, PartialEq)]
struct Operands {
    constants: ConstantPool,
    functions: FunctionTable,
    natives: Vec<NativeImport>,
    structures: Vec<StructLayout>,
    enumerations: Vec<EnumLayout>,
    interfaces: Vec<InterfaceTableRecord>,
    statics: BytecodeModuleSlotBuffer,
    paths: PathTable,
}

#[derive(Clone, PartialEq)]
struct Body {
    id: FunctionRef,
    identity: Option<ConcreteFunctionIdentity>,
    parameter_count: u16,
    slot_count: u32,
    params: TypeLayoutBuffer,
    slots: TypeLayoutBuffer,
    result: ValueType,
    parameter_slots: Vec<Slot>,
    semantic: BytecodeSemanticSlots,
    instructions: BytecodeInstructionBuffer,
}

impl IndexedEvidence {
    pub fn from_module(module: &BytecodeModule) -> Self {
        Self {
            operands: Operands {
                constants: module.constants.clone(),
                functions: module.function_table.clone(),
                natives: module.native_imports.clone(),
                structures: module.structures.clone(),
                enumerations: module.enumerations.clone(),
                interfaces: module.interface_tables.clone(),
                statics: module.module_slots.clone(),
                paths: module.paths.clone(),
            },
            bodies: module.functions.iter().map(Body::from_function).collect(),
        }
    }

    /// Compare the unchanged operand tables and every old body rooted under this
    /// owner (including the initializer body of a static owner). Debug fields are
    /// deliberately absent. The caller separately checks program module indices.
    pub fn preserves(&self, previous: &Self, owner: &DefinitionId) -> bool {
        if self.operands != previous.operands {
            return false;
        }
        let initializer = previous
            .operands
            .statics
            .iter()
            .find(|slot| &slot.contract.declaration == owner)
            .map(|slot| slot.initializer);
        previous.bodies.iter().all(|body| {
            let Some(identity) = &body.identity else {
                return true;
            };
            if !identity
                .enclosing_declaration()
                .is_some_and(|id| owner.contains(id))
                && initializer != Some(body.id)
            {
                return true;
            }
            self.bodies
                .iter()
                .find(|next| next.identity.as_ref() == Some(identity))
                .is_some_and(|next| body.same_executable_body(next))
        })
    }
}

impl Body {
    fn from_function(function: &BytecodeFunction) -> Self {
        Self {
            id: function.id,
            identity: function.identity.clone(),
            parameter_count: function.parameter_count,
            slot_count: function.slot_count,
            params: function.metadata.params.clone(),
            slots: function.metadata.slots.clone(),
            result: function.metadata.return_type,
            parameter_slots: function.metadata.parameter_slots.clone(),
            semantic: function.metadata.semantic.clone(),
            instructions: function.instructions.clone(),
        }
    }

    fn same_executable_body(&self, next: &Self) -> bool {
        self.parameter_count == next.parameter_count
            && self.slot_count == next.slot_count
            && self.params == next.params
            && self.slots == next.slots
            && self.result == next.result
            && self.parameter_slots == next.parameter_slots
            && self.semantic == next.semantic
            && self.instructions == next.instructions
    }
}

impl DefinitionReferences for IndexedEvidence {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        let operands = &self.operands;
        operands.functions.visit_definition_ids(visit, cancel)?;
        operands.natives.visit_definition_ids(visit, cancel)?;
        operands.structures.visit_definition_ids(visit, cancel)?;
        operands.enumerations.visit_definition_ids(visit, cancel)?;
        operands.interfaces.visit_definition_ids(visit, cancel)?;
        operands.statics.visit_definition_ids(visit, cancel)?;
        for body in &self.bodies {
            check_cancel(cancel)?;
            if let Some(identity) = &body.identity {
                identity.visit_definition_ids(visit, cancel)?;
            }
            body.semantic.visit_definition_ids(visit, cancel)?;
            body.instructions.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl NormalizeDefinitions for IndexedEvidence {
    fn normalize_definitions(
        &self,
        map: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        let operands = &self.operands;
        Ok(Self {
            operands: Operands {
                constants: operands.constants.clone(),
                paths: operands.paths.clone(),
                functions: map_records(&operands.functions, |record| {
                    Ok(FunctionRecord {
                        identity: optional(record.identity.as_ref(), map)?,
                        ..record.clone()
                    })
                })?,
                natives: operands.natives.normalize_definitions(map)?,
                structures: operands.structures.normalize_definitions(map)?,
                enumerations: operands.enumerations.normalize_definitions(map)?,
                interfaces: map_records(&operands.interfaces, |table| {
                    normalize_interface(table, map)
                })?,
                statics: operands.statics.normalize_definitions(map)?,
            },
            bodies: map_records(&self.bodies, |body| {
                Ok(Body {
                    identity: optional(body.identity.as_ref(), map)?,
                    semantic: normalize_slots(&body.semantic, map)?,
                    instructions: map_records(&body.instructions, |instruction| {
                        normalize_instruction(instruction, map)
                    })?,
                    id: body.id,
                    parameter_count: body.parameter_count,
                    slot_count: body.slot_count,
                    params: body.params.clone(),
                    slots: body.slots.clone(),
                    result: body.result,
                    parameter_slots: body.parameter_slots.clone(),
                })
            })?,
        })
    }
}

fn map_records<T, U>(
    records: &[T],
    map: impl FnMut(&T) -> Result<U, DefinitionReferenceError>,
) -> Result<Vec<U>, DefinitionReferenceError> {
    if records.len() > MAX_TABLE_RECORDS {
        return Err(DefinitionReferenceError::LimitExceeded);
    }
    records.iter().map(map).collect()
}

fn optional<T: NormalizeDefinitions>(
    record: Option<&T>,
    map: &mut DefinitionNormalization<'_>,
) -> Result<Option<T>, DefinitionReferenceError> {
    record
        .map(|record| record.normalize_definitions(map))
        .transpose()
}

fn normalize_interface(
    table: &InterfaceTableRecord,
    map: &mut DefinitionNormalization<'_>,
) -> Result<InterfaceTableRecord, DefinitionReferenceError> {
    Ok(InterfaceTableRecord {
        key: table.key.normalize_definitions(map)?,
        arguments: table.arguments.normalize_definitions(map)?,
        methods: map_records(&table.methods, |method| {
            Ok(InterfaceMethodSlot {
                method: map.reference(&method.method)?,
                target: method.target,
                arguments: method.arguments.normalize_definitions(map)?,
            })
        })?,
        parents: map_records(&table.parents, |parent| {
            Ok(InterfaceParentRecord {
                interface: parent.interface.normalize_definitions(map)?,
                implementation: parent.implementation.normalize_definitions(map)?,
                view: parent.view,
            })
        })?,
        view: table
            .view
            .as_ref()
            .map(|view| {
                Ok::<_, DefinitionReferenceError>(InterfaceViewRecord {
                    interface: view.interface.normalize_definitions(map)?,
                    results: map_records(&view.results, |result| {
                        Ok(InterfaceResultAdapter {
                            method: map.reference(&result.method)?,
                            implementation: result.implementation.normalize_definitions(map)?,
                        })
                    })?,
                })
            })
            .transpose()?,
    })
}

fn normalize_slots(
    slots: &BytecodeSemanticSlots,
    map: &mut DefinitionNormalization<'_>,
) -> Result<BytecodeSemanticSlots, DefinitionReferenceError> {
    Ok(BytecodeSemanticSlots {
        generic: optional(slots.generic.as_ref(), map)?,
        protocol_adapter: optional(slots.protocol_adapter.as_ref(), map)?,
        result: optional(slots.result.as_ref(), map)?,
        params: slots
            .params
            .iter()
            .map(|(&slot, ty)| Ok((slot, ty.normalize_definitions(map)?)))
            .collect::<Result<_, DefinitionReferenceError>>()?,
        slots: slots
            .slots
            .iter()
            .map(|(&slot, ty)| Ok((slot, ty.normalize_definitions(map)?)))
            .collect::<Result<_, DefinitionReferenceError>>()?,
    })
}

fn normalize_instruction(
    instruction: &BytecodeInstruction,
    map: &mut DefinitionNormalization<'_>,
) -> Result<BytecodeInstruction, DefinitionReferenceError> {
    use BytecodeInstruction as I;
    map.check()?;
    let mut result = instruction.clone();
    match &mut result {
        I::Await { future, .. } | I::MakeFuture { future, .. } => {
            *future = future.normalize_definitions(map)?
        }
        I::Call { callee, .. } => match callee {
            CallTarget::Shared { contract, .. } => {
                **contract = contract.normalize_definitions(map)?
            }
            CallTarget::InterfaceMethod { contract, .. } => {
                **contract = contract.normalize_definitions(map)?
            }
            other => other.visit_definition_ids(
                &mut |_| Err(DefinitionReferenceError::InvalidContract),
                map.cancellation(),
            )?,
        },
        I::MakeRange { ty, .. }
        | I::RepeatArray { element: ty, .. }
        | I::MakeArray { element: ty, .. } => *ty = ty.normalize_definitions(map)?,
        I::UpcastInterface { source, target, .. } => {
            *source = source.normalize_definitions(map)?;
            *target = target.normalize_definitions(map)?;
        }
        I::MakeInterface { target, .. } => match target {
            ConstructionTarget::Declared {
                arguments,
                operations,
                constructions,
                ..
            } => {
                *arguments = arguments.normalize_definitions(map)?;
                *operations = operations.normalize_definitions(map)?;
                *constructions = constructions.normalize_definitions(map)?;
            }
            ConstructionTarget::Bound(required) => {
                *required = required.normalize_definitions(map)?
            }
        },
        I::MakeStruct { arguments, .. }
        | I::MakeEnum { arguments, .. }
        | I::TestEnumVariant { arguments, .. }
        | I::ReadEnumPayload { arguments, .. } => {
            *arguments = arguments.normalize_definitions(map)?
        }
        I::ReadAggregateField {
            field: FieldRef { arguments, .. },
            ..
        }
        | I::WriteAggregateField {
            field: FieldRef { arguments, .. },
            ..
        } => *arguments = arguments.normalize_definitions(map)?,
        other => other.visit_definition_ids(
            &mut |_| Err(DefinitionReferenceError::InvalidContract),
            map.cancellation(),
        )?,
    }
    Ok(result)
}
