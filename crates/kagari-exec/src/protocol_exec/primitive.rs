//! Scalar operators and callable output.
//! Collections and library traits are proved from carried implementation records.
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_types::{
    conversion as numeric,
    language::{Protocol, operation::operator_output},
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
    Ok(None)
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
