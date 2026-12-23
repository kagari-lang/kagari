//! Encode checked source types at the compiler boundary.
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    abi::representation::ValueType,
    declarations::{TypeDefKind, native::NativeStorageLayout},
    numeric_exec::NumericOperation,
};
use kagari_hir::hir::expr::ops::BinaryOp;
use kagari_sema::typeck::scalar::integer_operator;
use kagari_types::{language::constructors::NativeTypeConstructor, scalar::BuiltinType};

/// The compiler owns executable representation; HIR carries no storage classification.
pub(crate) fn native_representation(id: &DefinitionId) -> TypeDefKind {
    if let Some(constructor) = NativeTypeConstructor::from_definition(id) {
        return TypeDefKind::Native(constructor);
    }
    TypeDefKind::NativeStorage(NativeStorageLayout::from_definition(id))
}

pub(crate) fn lower_numeric_operation(
    op: BinaryOp,
    input: BuiltinType,
    rhs: BuiltinType,
) -> Option<NumericOperation> {
    input.integer_layout()?;
    Some(NumericOperation {
        op: integer_operator(op)?,
        input,
        rhs: Some(rhs),
    })
}

/// Other relations can require Ordering and Option layouts during lowering.
pub(in crate::source) fn direct_order(input: ValueType) -> bool {
    matches!(
        input,
        ValueType::I32
            | ValueType::I64
            | ValueType::U64
            | ValueType::F32
            | ValueType::F64
            | ValueType::Char
    )
}
