//! Module-owned private nominal evidence, separate from public export authority.

use crate::{
    declarations::{TypeDeclaration, TypeDef, TypeDefKind, verify::type_definition_valid},
    decode_limits::{MAX_NESTED_RECORDS, MAX_TABLE_RECORDS},
};
use crate::{
    exec_types::PublicItem,
    layout::{
        EnumLayout, LayoutValidationError, StructLayout,
        definition::{FieldProof, enum_matches, struct_matches},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity, references::DefinitionReferenceError, references::DefinitionReferences,
    },
};
use std::collections::{HashMap, HashSet};

/// Validate private declarations and every carried layout for their exact identities.
///
/// For an internal `Cell<Hidden>`, this retains `Hidden`'s declaration and bounds
/// without exposing it as a public path. Declaration shape, owner, ordered binders,
/// bounds and member types are checked here; linked application proofs remain with
/// the executable proof owner. A declaration need not have an executable layout,
/// but every layout that is present must agree after substitution. Closed field and payload
/// projections also require a proof in the linked dependency scope.
///
/// Private names must be unique and disjoint from public type/trait names. This
/// routine never adds public items or treats external host schemas as local types.
/// Invalid authority/layout claims, resource limits and cancellation return errors.
pub fn validate(
    declarations: &[TypeDeclaration],
    public_items: &[PublicItem],
    module: &ModuleIdentity,
    structures: &[StructLayout],
    enumerations: &[EnumLayout],
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    check_cancel(cancel)?;
    limit(declarations.len(), MAX_TABLE_RECORDS)?;
    let mut names = HashSet::new();
    for item in public_items {
        check_cancel(cancel)?;
        if matches!(item, PublicItem::Type(_) | PublicItem::Trait(_)) {
            names.insert(item.name());
        }
    }
    let mut private = HashMap::new();
    for declaration in declarations {
        check_cancel(cancel)?;
        let ty = &declaration.definition;
        declaration_limits(ty)?;
        declaration
            .visit_definition_ids(&mut |_| Ok(()), cancel)
            .map_err(|error| match error {
                DefinitionReferenceError::Cancelled => LayoutValidationError::Cancelled,
                DefinitionReferenceError::LimitExceeded => LayoutValidationError::Limit {
                    resource: "private type shape",
                    limit: MAX_NESTED_RECORDS,
                },
                _ => LayoutValidationError::Invalid,
            })?;
        let valid = {
            let view = &declaration.declaration;
            view.module() == module
        } && !matches!(ty.kind, TypeDefKind::Native(_))
            && names.insert(ty.name.as_str())
            && private
                .insert(declaration.declaration.clone(), ty)
                .is_none()
            && (!matches!(ty.kind, TypeDefKind::NativeStorage(_)) || ty.fields.is_empty())
            && type_definition_valid(ty, &declaration.declaration, cancel);
        check_cancel(cancel)?;
        if !valid {
            return Err(LayoutValidationError::Invalid);
        }
    }
    for layout in structures {
        check_cancel(cancel)?;
        if let Some(ty) = private.get(&layout.declaration) {
            let valid = struct_matches(layout, ty, FieldProof::Local, cancel).unwrap_or(false);
            check_cancel(cancel)?;
            if !valid {
                return Err(LayoutValidationError::Invalid);
            }
        }
    }
    for layout in enumerations {
        check_cancel(cancel)?;
        if let Some(ty) = private.get(&layout.declaration) {
            let valid = enum_matches(layout, ty, FieldProof::Local, cancel).unwrap_or(false);
            check_cancel(cancel)?;
            if !valid {
                return Err(LayoutValidationError::Invalid);
            }
        }
    }
    Ok(())
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), LayoutValidationError> {
    cancel.check().map_err(|_| LayoutValidationError::Cancelled)
}

fn limit(count: usize, maximum: usize) -> Result<(), LayoutValidationError> {
    if count > maximum {
        return Err(LayoutValidationError::Limit {
            resource: "private type records",
            limit: maximum,
        });
    }
    Ok(())
}

fn declaration_limits(ty: &TypeDef) -> Result<(), LayoutValidationError> {
    for count in [
        ty.generic_params.len(),
        ty.bounds.len(),
        ty.fields.len(),
        ty.variants.len(),
    ] {
        limit(count, MAX_NESTED_RECORDS)?;
    }
    for bound in &ty.bounds {
        limit(bound.constraints.len(), MAX_NESTED_RECORDS)?;
    }
    for variant in &ty.variants {
        limit(variant.payload.len(), MAX_NESTED_RECORDS)?;
    }
    Ok(())
}
