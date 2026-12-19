//! Symbolic operation dependencies without a selected executable binding.

use super::Protocol;
use crate::{
    scalar::BuiltinType,
    ty::{
        NominalTy, Ty, TyKind,
        substitution::{MAX_TYPE_NODES, TypeSubstitution, TypeTransformError},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NativeCallableRequirement {
    pub receiver: Ty,
    pub interface: NominalTy,
    pub member: DefinitionId,
    pub arguments: Vec<Ty>,
}

impl NativeCallableRequirement {
    pub fn apply(
        &self,
        substitution: &TypeSubstitution<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if self.arguments.len() > MAX_TYPE_NODES {
            return Err(TypeTransformError::LimitExceeded);
        }
        Ok(Self {
            receiver: substitution.apply(&self.receiver, cancel)?,
            interface: substitution.apply_nominal(&self.interface, cancel)?,
            member: self.member.clone(),
            arguments: self
                .arguments
                .iter()
                .map(|ty| substitution.apply(ty, cancel))
                .collect::<Result<_, _>>()?,
        })
    }
}

impl DefinitionReferences for NativeCallableRequirement {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if self.arguments.len() > MAX_TYPE_NODES {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        self.receiver.visit_definition_ids(visit, cancel)?;
        self.interface.visit_definition_ids(visit, cancel)?;
        check_cancel(cancel)?;
        visit(&self.member)?;
        self.arguments.visit_definition_ids(visit, cancel)
    }
}

/// A zero-argument call uses unit; all other calls pass a positional tuple.
pub fn callable_arguments(params: &[Ty]) -> Ty {
    if params.is_empty() {
        Ty::builtin(BuiltinType::Unit)
    } else {
        Ty::tuple(params.to_vec())
    }
}

/// Compute the intrinsic Output of the applied operator. Callers must also
/// validate any written equalities and rule out competing implementations.
pub fn operator_output(interface: &NominalTy, receiver: &Ty) -> Option<Ty> {
    let kind = Protocol::from_definition(&interface.declaration)?;
    if kind == Protocol::Fn
        && let TyKind::Function { params, result } = receiver.kind()
    {
        let arguments = callable_arguments(params);
        return (interface.arguments == [arguments]).then(|| result.as_ref().clone());
    }
    if kind == Protocol::Index
        && let TyKind::Array(element) = receiver.kind()
    {
        return matches!(
            interface.single_argument().map(Ty::kind),
            Some(TyKind::Builtin(BuiltinType::U64))
        )
        .then(|| element.as_ref().clone());
    }
    let TyKind::Builtin(lhs) = receiver.kind() else {
        return None;
    };
    if interface.arguments.is_empty() {
        let unary = match kind {
            Protocol::Not => *lhs == BuiltinType::Bool || lhs.integer_layout().is_some(),
            Protocol::Neg => {
                lhs.integer_layout().is_some_and(|(_, signed)| signed)
                    || matches!(lhs, BuiltinType::F32 | BuiltinType::F64)
            }
            _ => false,
        };
        return unary.then(|| receiver.clone());
    }
    let Some(TyKind::Builtin(rhs)) = interface.single_argument().map(Ty::kind) else {
        return None;
    };
    let binary = match kind {
        Protocol::Shl | Protocol::Shr => {
            lhs.integer_layout().is_some() && rhs.integer_layout().is_some()
        }
        Protocol::BitAnd | Protocol::BitOr | Protocol::BitXor => {
            lhs == rhs && lhs.integer_layout().is_some()
        }
        _ => kind.binary_operator() && lhs == rhs && lhs.number_type().is_some(),
    };
    binary.then(|| receiver.clone())
}
