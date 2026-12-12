use crate::{
    abi::representation::{ValueType, semantic_representation},
    numeric_exec::NumericOperation,
};
use kagari_types::{
    language::binding,
    range::RangeKind,
    ty::{
        Ty, TyKind,
        validation::{concrete_type_valid, types_in_scope},
    },
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinaryOp {
    Numeric(NumericOperation),
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    NotEq,
    IdentityEq,
    IdentityNotEq,
    Lt,
    Gt,
    Le,
    Ge,
    AndAnd,
    OrOr,
}

/// Predicate on a counted loop's committed index and its limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopPredicate {
    Less,
    NotEqual,
}

/// Validate endpoint presence and physical types using the range's semantic type.
pub fn range_operands_valid(ty: &Ty, start: Option<ValueType>, end: Option<ValueType>) -> bool {
    let TyKind::Range(item, kind) = ty.kind() else {
        return false;
    };
    ty.within_wire_limits()
        && concrete_type_valid(ty, &Default::default())
        && start == kind.has_start().then(|| semantic_representation(item))
        && end == kind.has_end().then(|| semantic_representation(item))
}

pub fn range_bound_valid(range: &Ty, bound: &Ty) -> bool {
    let (TyKind::Range(item, kind), TyKind::Enum(nominal)) = (range.kind(), bound.kind()) else {
        return false;
    };
    range.within_wire_limits()
        && bound.within_wire_limits()
        && types_in_scope([range, bound], &[], &Default::default())
        && binding::matches(&nominal.declaration, &binding::bound_declaration())
        && nominal.arguments.len() == 1
        && nominal.associated_types.is_empty()
        && (*kind == RangeKind::Full || nominal.arguments[0] == **item)
}

/// Whether the static script type exposes object identity. Generic arguments
/// do not change a known object's category; interfaces hide that category.
pub fn object_identity_type(ty: &Ty) -> bool {
    matches!(
        (ty).kind(),
        TyKind::Struct(_) | TyKind::NativeObject(_) | TyKind::Array(_)
    )
}
