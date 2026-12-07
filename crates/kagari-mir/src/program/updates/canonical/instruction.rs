//! Encoding of normalized instructions in MIR update evidence.
use crate::instruction::ConstructionTarget;
use crate::{
    ids::{InstanceId, LocalId, ModuleSlotId},
    instruction::{Constant, Instruction, MirValue, StructFieldInitBuffer, ValueBuffer},
    program::updates::canonical::operands::{
        AggregateFieldRefRecord, CallTargetRecord, PathRefRecord,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::DefinitionEncoding,
    },
};
use kagari_exec::{
    call_contracts::wire::evidence::EvidenceRecord,
    declarations::wire::leaf::NominalTyRecord,
    exec_types::wire::bridge::InterfaceTableKeyRecord,
    native_import::wire::NativeCallableApplicationRecord,
    numeric_exec::{NumericConversion, NumericOperation},
    operations::{BinaryOp, UnaryOp},
    type_wire::WireType,
};
use serde::Serialize;

/// Positional tags and operands used by the canonical evidence format.
#[derive(Serialize)]
pub(super) enum InstructionRecord {
    Await {
        dst: MirValue,
        value: MirValue,
        future: WireType,
    },
    Convert {
        dst: MirValue,
        src: MirValue,
        conversion: NumericConversion,
    },
    Numeric {
        dst: MirValue,
        operation: NumericOperation,
        lhs: MirValue,
        rhs: Option<MirValue>,
    },

    LoadConst {
        dst: MirValue,
        constant: Constant,
    },
    LoadLocal {
        dst: MirValue,
        local: LocalId,
    },
    LoadModule {
        dst: MirValue,
        slot: ModuleSlotId,
    },
    StoreLocal {
        local: LocalId,
        src: MirValue,
    },
    StoreModule {
        slot: ModuleSlotId,
        src: MirValue,
    },
    Move {
        dst: MirValue,
        src: MirValue,
    },
    Unary {
        dst: MirValue,
        op: UnaryOp,
        operand: MirValue,
    },
    Binary {
        dst: MirValue,
        op: BinaryOp,
        lhs: MirValue,
        rhs: MirValue,
    },
    Call {
        dst: Option<MirValue>,
        callee: CallTargetRecord,
        args: ValueBuffer,
    },
    MakeTuple {
        dst: MirValue,
        elements: ValueBuffer,
    },
    // Preserve the positional discriminants of the canonical evidence format.
    #[serde(skip_serializing)]
    #[allow(dead_code, reason = "reserves an evidence tag")]
    ReservedRangeBound,
    MakeRange {
        dst: MirValue,
        start: Option<MirValue>,
        end: Option<MirValue>,
        ty: WireType,
    },
    RepeatArray {
        element: WireType,
        dst: MirValue,
        value: MirValue,
        count: MirValue,
    },
    MakeArray {
        element: WireType,
        dst: MirValue,
        elements: ValueBuffer,
    },
    MakeFuture {
        dst: MirValue,
        function: InstanceId,
        arguments: ValueBuffer,
        future: WireType,
    },
    MakeClosure {
        dst: MirValue,
        function: InstanceId,
        captures: ValueBuffer,
    },
    MakeCell {
        dst: MirValue,
        value: MirValue,
    },
    ReadCell {
        dst: MirValue,
        cell: MirValue,
    },
    WriteCell {
        cell: MirValue,
        value: MirValue,
    },
    UpcastInterface {
        dst: MirValue,
        value: MirValue,
        source: NominalTyRecord,
        target: NominalTyRecord,
    },
    MakeInterface {
        dst: MirValue,
        value: MirValue,
        target: ConstructionTargetRecord,
    },
    MakeStruct {
        dst: MirValue,
        structure: NominalTyRecord,
        fields: StructFieldInitBuffer,
    },
    MakeEnum {
        dst: MirValue,
        enumeration: NominalTyRecord,
        variant: usize,
        fields: ValueBuffer,
    },
    TestEnumVariant {
        dst: MirValue,
        value: MirValue,
        enumeration: NominalTyRecord,
        variant: usize,
    },
    ReadEnumPayload {
        dst: MirValue,
        value: MirValue,
        enumeration: NominalTyRecord,
        variant: usize,
        index: usize,
    },
    ReadAggregateField {
        dst: MirValue,
        base: MirValue,
        field: AggregateFieldRefRecord,
    },
    WriteAggregateField {
        base: MirValue,
        field: AggregateFieldRefRecord,
        value: MirValue,
    },
    ReadAggregateIndex {
        dst: MirValue,
        base: MirValue,
        index: MirValue,
    },
    WriteAggregateIndex {
        base: MirValue,
        index: MirValue,
        value: MirValue,
    },
    ReadPath {
        dst: MirValue,
        root_or_view: MirValue,
        path: PathRefRecord,
        dynamic_args: ValueBuffer,
    },
    SetPath {
        root_or_view: MirValue,
        path: PathRefRecord,
        dynamic_args: ValueBuffer,
        value: MirValue,
    },
    ModifyPath {
        dst: Option<MirValue>,
        root_or_view: MirValue,
        path: PathRefRecord,
        dynamic_args: ValueBuffer,
        op: BinaryOp,
        value: MirValue,
    },
    MakePathView {
        dst: MirValue,
        root_or_view: MirValue,
        path: PathRefRecord,
        dynamic_args: ValueBuffer,
    },
}

impl InstructionRecord {
    /// Encode operands against the instruction-local definition table.
    pub(super) fn encode(
        value: &Instruction,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match value {
            Instruction::Await { dst, value, future } => Self::Await {
                dst: *dst,
                value: *value,
                future: WireType::encode(future, encoding, cancel)?,
            },
            Instruction::Convert {
                dst,
                src,
                conversion,
            } => Self::Convert {
                dst: *dst,
                src: *src,
                conversion: *conversion,
            },
            Instruction::Numeric {
                dst,
                operation,
                lhs,
                rhs,
            } => Self::Numeric {
                dst: *dst,
                operation: *operation,
                lhs: *lhs,
                rhs: *rhs,
            },

            Instruction::LoadConst { dst, constant } => Self::LoadConst {
                dst: *dst,
                constant: constant.clone(),
            },
            Instruction::LoadLocal { dst, local } => Self::LoadLocal {
                dst: *dst,
                local: *local,
            },
            Instruction::LoadModule { dst, slot } => Self::LoadModule {
                dst: *dst,
                slot: *slot,
            },
            Instruction::StoreLocal { local, src } => Self::StoreLocal {
                local: *local,
                src: *src,
            },
            Instruction::StoreModule { slot, src } => Self::StoreModule {
                slot: *slot,
                src: *src,
            },
            Instruction::Move { dst, src } => Self::Move {
                dst: *dst,
                src: *src,
            },
            Instruction::Unary { dst, op, operand } => Self::Unary {
                dst: *dst,
                op: *op,
                operand: *operand,
            },
            Instruction::Binary { dst, op, lhs, rhs } => Self::Binary {
                dst: *dst,
                op: *op,
                lhs: *lhs,
                rhs: *rhs,
            },
            Instruction::Call { dst, callee, args } => Self::Call {
                dst: *dst,
                callee: CallTargetRecord::encode(callee, cancel)?,
                args: args.clone(),
            },
            Instruction::MakeTuple { dst, elements } => Self::MakeTuple {
                dst: *dst,
                elements: elements.clone(),
            },
            Instruction::MakeRange {
                dst,
                start,
                end,
                ty,
            } => Self::MakeRange {
                dst: *dst,
                start: *start,
                end: *end,
                ty: WireType::encode(ty, encoding, cancel)?,
            },
            Instruction::RepeatArray {
                element,
                dst,
                value,
                count,
            } => Self::RepeatArray {
                element: WireType::encode(element, encoding, cancel)?,
                dst: *dst,
                value: *value,
                count: *count,
            },
            Instruction::MakeArray {
                element,
                dst,
                elements,
            } => Self::MakeArray {
                element: WireType::encode(element, encoding, cancel)?,
                dst: *dst,
                elements: elements.clone(),
            },
            Instruction::MakeFuture {
                dst,
                function,
                arguments,
                future,
            } => Self::MakeFuture {
                dst: *dst,
                function: *function,
                arguments: arguments.clone(),
                future: WireType::encode(future, encoding, cancel)?,
            },
            Instruction::MakeClosure {
                dst,
                function,
                captures,
            } => Self::MakeClosure {
                dst: *dst,
                function: *function,
                captures: captures.clone(),
            },
            Instruction::MakeCell { dst, value } => Self::MakeCell {
                dst: *dst,
                value: *value,
            },
            Instruction::ReadCell { dst, cell } => Self::ReadCell {
                dst: *dst,
                cell: *cell,
            },
            Instruction::WriteCell { cell, value } => Self::WriteCell {
                cell: *cell,
                value: *value,
            },
            Instruction::UpcastInterface {
                dst,
                value,
                source,
                target,
            } => Self::UpcastInterface {
                dst: *dst,
                value: *value,
                source: NominalTyRecord::encode(source, encoding, cancel)?,
                target: NominalTyRecord::encode(target, encoding, cancel)?,
            },
            Instruction::MakeInterface { dst, value, target } => Self::MakeInterface {
                dst: *dst,
                value: *value,
                target: ConstructionTargetRecord::encode(target, encoding, cancel)?,
            },
            Instruction::MakeStruct {
                dst,
                structure,
                fields,
            } => Self::MakeStruct {
                dst: *dst,
                structure: NominalTyRecord::encode(structure, encoding, cancel)?,
                fields: fields.clone(),
            },
            Instruction::MakeEnum {
                dst,
                enumeration,
                variant,
                fields,
            } => Self::MakeEnum {
                dst: *dst,
                enumeration: NominalTyRecord::encode(enumeration, encoding, cancel)?,
                variant: *variant,
                fields: fields.clone(),
            },
            Instruction::TestEnumVariant {
                dst,
                value,
                enumeration,
                variant,
            } => Self::TestEnumVariant {
                dst: *dst,
                value: *value,
                enumeration: NominalTyRecord::encode(enumeration, encoding, cancel)?,
                variant: *variant,
            },
            Instruction::ReadEnumPayload {
                dst,
                value,
                enumeration,
                variant,
                index,
            } => Self::ReadEnumPayload {
                dst: *dst,
                value: *value,
                enumeration: NominalTyRecord::encode(enumeration, encoding, cancel)?,
                variant: *variant,
                index: *index,
            },
            Instruction::ReadAggregateField { dst, base, field } => Self::ReadAggregateField {
                dst: *dst,
                base: *base,
                field: AggregateFieldRefRecord::encode(field, encoding, cancel)?,
            },
            Instruction::WriteAggregateField { base, field, value } => Self::WriteAggregateField {
                base: *base,
                field: AggregateFieldRefRecord::encode(field, encoding, cancel)?,
                value: *value,
            },
            Instruction::ReadAggregateIndex { dst, base, index } => Self::ReadAggregateIndex {
                dst: *dst,
                base: *base,
                index: *index,
            },
            Instruction::WriteAggregateIndex { base, index, value } => Self::WriteAggregateIndex {
                base: *base,
                index: *index,
                value: *value,
            },
            Instruction::ReadPath {
                dst,
                root_or_view,
                path,
                dynamic_args,
            } => Self::ReadPath {
                dst: *dst,
                root_or_view: *root_or_view,
                path: PathRefRecord::encode(path, encoding, cancel)?,
                dynamic_args: dynamic_args.clone(),
            },
            Instruction::SetPath {
                root_or_view,
                path,
                dynamic_args,
                value,
            } => Self::SetPath {
                root_or_view: *root_or_view,
                path: PathRefRecord::encode(path, encoding, cancel)?,
                dynamic_args: dynamic_args.clone(),
                value: *value,
            },
            Instruction::ModifyPath {
                dst,
                root_or_view,
                path,
                dynamic_args,
                op,
                value,
            } => Self::ModifyPath {
                dst: *dst,
                root_or_view: *root_or_view,
                path: PathRefRecord::encode(path, encoding, cancel)?,
                dynamic_args: dynamic_args.clone(),
                op: *op,
                value: *value,
            },
            Instruction::MakePathView {
                dst,
                root_or_view,
                path,
                dynamic_args,
            } => Self::MakePathView {
                dst: *dst,
                root_or_view: *root_or_view,
                path: PathRefRecord::encode(path, encoding, cancel)?,
                dynamic_args: dynamic_args.clone(),
            },
        })
    }
}

#[derive(Serialize)]
pub(super) enum ConstructionTargetRecord {
    Declared {
        implementation: InterfaceTableKeyRecord,
        arguments: Vec<WireType>,
        operations: Vec<NativeCallableApplicationRecord>,
        constructions: Vec<EvidenceRecord>,
    },
}

impl ConstructionTargetRecord {
    fn encode(
        value: &ConstructionTarget,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match value {
            ConstructionTarget::Declared {
                implementation,
                arguments,
                operations,
                constructions,
            } => Self::Declared {
                implementation: InterfaceTableKeyRecord::encode(implementation, encoding, cancel)?,
                arguments: arguments
                    .iter()
                    .map(|ty| WireType::encode(ty, encoding, cancel))
                    .collect::<Result<_, _>>()?,
                operations: operations
                    .iter()
                    .map(|value| NativeCallableApplicationRecord::encode(value, encoding, cancel))
                    .collect::<Result<_, _>>()?,
                constructions: constructions
                    .iter()
                    .map(|value| EvidenceRecord::encode_construction(value, encoding, cancel))
                    .collect::<Result<_, _>>()?,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{CallTargetRecord, InstructionRecord};
    use crate::{
        ids::TempId,
        instruction::{CallTarget, Instruction, MirValue, RuntimeHelper},
    };
    use bincode::serialize;
    use kagari_base::identity::wire::PortableDefinitionTable;
    use kagari_exec::abi::representation::ValueType;
    use kagari_types::{range::RangeKind, scalar::BuiltinType, ty::Ty};

    #[test]
    fn canonical_instruction_bytes_keep_positional_tags() {
        let encoding = PortableDefinitionTable::encode([]).unwrap();
        let cancel = Default::default();
        let record = InstructionRecord::encode(
            &Instruction::MakeRange {
                dst: MirValue {
                    temp: TempId::new(0),
                    ty: ValueType::HeapObject,
                },
                start: Some(MirValue {
                    temp: TempId::new(1),
                    ty: ValueType::I32,
                }),
                end: None,
                ty: Ty::range(Box::new(Ty::builtin(BuiltinType::I32)), RangeKind::From),
            },
            &encoding,
            &cancel,
        )
        .unwrap();
        assert_eq!(serialize(&record).unwrap()[..4], 14u32.to_le_bytes());

        let target = CallTarget::RuntimeHelper(RuntimeHelper::DynamicCall);
        let record = CallTargetRecord::encode(&target, &cancel).unwrap();
        assert_eq!(serialize(&record).unwrap(), [7, 0, 0, 0, 4, 0, 0, 0]);
    }
}
