use crate::numeric_exec::NumericOperation;
use kagari_types::ty::{Ty, TyKind};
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

/// Whether the static script type exposes object identity. Generic arguments
/// do not change a known object's category; interfaces hide that category.
pub fn object_identity_type(ty: &Ty) -> bool {
    matches!(
        (ty).kind(),
        TyKind::Struct(_) | TyKind::NativeObject(_) | TyKind::Array(_)
    )
}
