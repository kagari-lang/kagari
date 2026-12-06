//! Scalar operators, callable output and Iterator's identity Iterable rule.
//! Collections and library traits are proved from carried implementation records.
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_types::{
    conversion as numeric,
    language::Protocol,
    scalar::BuiltinType,
    ty::{
        GenericBound, NominalTy, Ty, TyKind,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};
use std::collections::BTreeMap;

pub fn applied(kind: Protocol, arguments: Vec<Ty>) -> Result<NominalTy, TypeTransformError> {
    Ok(NominalTy {
        declaration: kind.definition(),
        arguments,
        associated_types: BTreeMap::new(),
    })
}

pub fn requirements(
    interface: &NominalTy,
    receiver: &Ty,
    cancel: &CancellationToken,
) -> Result<Option<Vec<GenericBound>>, TypeTransformError> {
    let copier = TypeSubstitution::default();
    copier.apply_nominal(interface, cancel)?;
    copier.apply(receiver, cancel)?;

    if Protocol::from_definition(&interface.declaration) == Some(Protocol::From)
        && interface.associated_types.is_empty()
        && (interface.arguments.as_slice() == [receiver.clone()]
            || matches!((receiver.kind(), interface.single_argument().map(Ty::kind)), (TyKind::Builtin(target), Some(TyKind::Builtin(source))) if numeric::lossless_from(*source, *target)))
    {
        return Ok(Some(vec![]));
    }
    if let Some(output) = operator_output(interface, receiver) {
        return Ok(interface
            .associated_types
            .iter()
            .all(|(member, ty)| {
                Some(member.clone())
                    == (interface.declaration)
                        .child(DefinitionKind::AssociatedType, "Output", 0)
                        .ok()
                    && *ty == output
            })
            .then(Vec::new));
    }
    Ok(identity_iterator(interface, receiver).map(|required| {
        vec![GenericBound {
            ty: receiver.clone(),
            constraints: vec![required],
        }]
    }))
}

pub fn associated_output(
    interface: &NominalTy,
    receiver: &Ty,
    member: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<Option<Ty>, TypeTransformError> {
    let copier = TypeSubstitution::default();
    copier.apply_nominal(interface, cancel)?;
    copier.apply(receiver, cancel)?;

    Ok(
        if Some(member.clone())
            == (interface.declaration)
                .child(DefinitionKind::AssociatedType, "Output", 0)
                .ok()
        {
            operator_output(interface, receiver)
        } else {
            None
        },
    )
}

fn operator_output(interface: &NominalTy, receiver: &Ty) -> Option<Ty> {
    let kind = Protocol::from_definition(&interface.declaration)?;
    if kind == Protocol::Fn
        && let TyKind::Function { params, result } = receiver.kind()
    {
        let arguments = if params.is_empty() {
            Ty::builtin(BuiltinType::Unit)
        } else {
            Ty::tuple(params.clone())
        };
        return (interface.arguments == [arguments]).then(|| result.as_ref().clone());
    }
    if kind == Protocol::Index
        && let TyKind::Array(element) = receiver.kind()
    {
        return matches!(interface.single_argument().map(Ty::kind), Some(TyKind::Builtin(ty)) if ty.integer_layout().is_some()).then(|| element.as_ref().clone());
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

pub fn identity_iterator(interface: &NominalTy, receiver: &Ty) -> Option<NominalTy> {
    if Protocol::from_definition(&interface.declaration) != Some(Protocol::Iterable)
        || !interface.arguments.is_empty()
    {
        return None;
    }
    let mut required = applied(Protocol::Iterator, vec![]).ok()?;
    for (member, ty) in &interface.associated_types {
        if Some(member.clone())
            == (interface.declaration)
                .child(DefinitionKind::AssociatedType, "Item", 0)
                .ok()
        {
            required.associated_types.insert(
                (required.declaration)
                    .child(DefinitionKind::AssociatedType, "Item", 0)
                    .ok()?,
                ty.clone(),
            );
        } else if Some(member.clone())
            != (interface.declaration)
                .child(DefinitionKind::AssociatedType, "Iter", 0)
                .ok()
            || ty != receiver
        {
            return None;
        }
    }
    Some(required)
}
