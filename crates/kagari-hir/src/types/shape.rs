//! Bounds and declaration references at the authored HIR boundary.
use crate::types::{NominalType, TypeId};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use smallvec::{SmallVec, smallvec};

type PendingTypes<'a> = SmallVec<[(&'a TypeId, usize); 8]>;

impl DefinitionReferences for TypeId {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        visit_types(smallvec![(self, 0)], 0, visit, cancel)
    }
}

impl DefinitionReferences for NominalType {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        let mut pending = PendingTypes::new();
        nominal(self, 1, &mut pending, visit, cancel)?;
        visit_types(pending, 1, visit, cancel)
    }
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
        match ty {
            TypeId::Tuple(items) => append(items.iter(), next, &mut pending)?,
            TypeId::Function { params, result } => {
                append(params.iter(), next, &mut pending)?;
                pending.push((result, next));
            }
            TypeId::Range(item, _) | TypeId::Array(item) => pending.push((item, next)),

            TypeId::NativeObject(ty)
            | TypeId::Struct(ty)
            | TypeId::Enum(ty)
            | TypeId::Trait(ty) => nominal(ty, next, &mut pending, visit, cancel)?,
            TypeId::Projection {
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
            TypeId::Inference(_) | TypeId::Unknown | TypeId::Error | TypeId::Builtin(_) => {}
            TypeId::Host(id) | TypeId::SelfType(id) => visit(id)?,
            TypeId::Generic(parameter) => visit(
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
    ty: &'a NominalType,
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
    items: impl Iterator<Item = &'a TypeId>,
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
    use kagari_types::scalar::BuiltinType;

    #[test]
    fn portable_type_shape_limits_apply_before_recursive_conversion() {
        let cancel = CancellationToken::default();
        let mut ty = TypeId::Builtin(BuiltinType::I32);
        for _ in 0..64 {
            ty = TypeId::Tuple(vec![ty]);
        }
        assert_eq!(ty.check_resource_limits(&cancel), Ok(()));
        let oversized = TypeId::Tuple(vec![ty]);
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
