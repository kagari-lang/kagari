//! Core scalar operations over closed engine representation facts.
use crate::language::semantics as traits;
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    surface::{BuiltinTypeFamily, builtin_type_spec},
    ty::{Ty, TyKind},
};

/// Recognizes intrinsic signed/unsigned integer and floating-point families.
pub fn is_numeric(ty: &Ty) -> bool {
    matches!(
        builtin_family(ty),
        Some(
            BuiltinTypeFamily::SignedInteger
                | BuiltinTypeFamily::UnsignedInteger
                | BuiltinTypeFamily::Float
        )
    )
}

/// Checks intrinsic signed integer/float negation; unsigned types are excluded.
pub fn supports_unary_negation(ty: &Ty) -> bool {
    matches!(
        builtin_family(ty),
        Some(BuiltinTypeFamily::SignedInteger | BuiltinTypeFamily::Float)
    )
}

/// Requires equal intrinsic numeric operand types.
pub fn supports_arithmetic(lhs: &Ty, rhs: &Ty) -> bool {
    lhs == rhs && is_numeric(lhs)
}

/// Checks intrinsic ordering for equal numeric types or equal character types.
pub fn supports_ordering(lhs: &Ty, rhs: &Ty) -> bool {
    supports_arithmetic(lhs, rhs) || (lhs == rhs && lhs == &Ty::builtin(BuiltinType::Char))
}

/// Requires both operands to have intrinsic Bool type.
pub fn supports_boolean_logic(lhs: &Ty, rhs: &Ty) -> bool {
    lhs == &Ty::builtin(BuiltinType::Bool) && rhs == &Ty::builtin(BuiltinType::Bool)
}

/// Checks the intrinsic scalar specification's constant-safe type flag.
pub fn supports_const_type(ty: &Ty) -> bool {
    match ty.kind() {
        TyKind::Builtin(builtin) => builtin_type_spec(*builtin).is_some_and(|spec| spec.const_safe),
        _ => false,
    }
}

/// Checks intrinsic Eq and Hash capabilities without a user implementation catalog.
pub fn supports_hash_key(ty: &Ty, cancel: &CancellationToken) -> bool {
    traits::intrinsic_holds(Protocol::Eq, ty, None, &Default::default(), cancel)
        && traits::intrinsic_holds(Protocol::Hash, ty, None, &Default::default(), cancel)
}

fn builtin_family(ty: &Ty) -> Option<BuiltinTypeFamily> {
    let TyKind::Builtin(builtin) = ty.kind() else {
        return None;
    };
    builtin_type_spec(*builtin).map(|spec| spec.family)
}
