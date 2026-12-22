//! Bounds and declaration references at the authored HIR boundary.
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
    },
};
use kagari_types::ty::{NominalTy, Ty, TyKind};
use smallvec::{SmallVec, smallvec};

type PendingTypes<'a> = SmallVec<[(&'a Ty, usize); 8]>;

pub(super) fn visit_source_type(
    ty: &Ty,
    visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    visit_types(smallvec![(ty, 0)], 0, visit, cancel)
}

fn visit_types(
    mut pending: PendingTypes<'_>,
    mut nodes: usize,
    visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    while let Some((ty, depth)) = pending.pop() {
        check_cancel(cancel)?;
        nodes += 1;
        if nodes > 4096 || depth > 64 {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        let next = depth + 1;
        match ty.kind() {
            TyKind::Tuple(items) => append(items.iter(), next, &mut pending)?,
            TyKind::Function { params, result } => {
                append(params.iter(), next, &mut pending)?;
                pending.push((result, next));
            }
            TyKind::Range(item, _) | TyKind::Array(item) => pending.push((item, next)),

            TyKind::Host(ty)
            | TyKind::NativeObject(ty)
            | TyKind::Struct(ty)
            | TyKind::ValueStruct(ty)
            | TyKind::Enum(ty)
            | TyKind::Trait(ty) => nominal(ty, next, &mut pending, visit, cancel)?,
            TyKind::Projection {
                arguments,
                receiver,
                interface,
                member,
            } => {
                visit(member)?;
                append(arguments.iter(), next, &mut pending)?;
                pending.push((receiver, next));
                nominal(interface, next, &mut pending, visit, cancel)?;
            }
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error | TyKind::Builtin(_) => {}
            TyKind::SelfType(id) => visit(id)?,
            TyKind::Parameter(parameter) => visit(
                parameter
                    .owner
                    .authored()
                    .ok_or(DefinitionReferenceError::InvalidContract)?,
            )?,
        }
        if pending.len() > 4096 {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
    }
    Ok(())
}

fn nominal<'a>(
    ty: &'a NominalTy,
    depth: usize,
    pending: &mut PendingTypes<'a>,
    visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    visit(&ty.declaration)?;
    for member in ty.associated_types.keys() {
        check_cancel(cancel)?;
        visit(member)?;
    }
    append(
        ty.arguments.iter().chain(ty.associated_types.values()),
        depth,
        pending,
    )
}

fn append<'a>(
    items: impl Iterator<Item = &'a Ty>,
    depth: usize,
    pending: &mut PendingTypes<'a>,
) -> Result<(), DefinitionReferenceError> {
    for item in items {
        if pending.len() == 4096 {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        pending.push((item, depth));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TyExt;
    use kagari_types::scalar::BuiltinType;

    #[test]
    fn portable_type_shape_limits_apply_before_recursive_conversion() {
        let cancel = CancellationToken::default();
        let mut ty = Ty::builtin(BuiltinType::I32);
        for _ in 0..64 {
            ty = Ty::tuple(vec![ty]);
        }
        assert_eq!(ty.check_resource_limits(&cancel), Ok(()));
        let oversized = Ty::tuple(vec![ty]);
        assert_eq!(
            oversized.check_resource_limits(&cancel),
            Err(DefinitionReferenceError::LimitExceeded)
        );
        cancel.cancel();
        assert_eq!(
            oversized.check_resource_limits(&cancel),
            Err(DefinitionReferenceError::Cancelled)
        );
    }
}
