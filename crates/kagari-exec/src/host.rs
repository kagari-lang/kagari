//! Nominal host dependencies include signatures and layouts, even without a call.

use crate::{
    declarations::{FnDecl, TypeDeclaration},
    exec_types::PublicItem,
    layout::{EnumLayout, LayoutValidationError, StructLayout},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_types::ty::{Ty, TyKind};
use std::{collections::BTreeSet, slice};

pub mod external;

pub fn references(
    items: &[PublicItem],
    structures: &[StructLayout],
    enums: &[EnumLayout],
    cancel: &CancellationToken,
) -> Result<BTreeSet<DefinitionId>, Cancelled> {
    let mut pending = Vec::new();
    for item in items {
        cancel.check()?;
        let functions: &[FnDecl] = match item {
            PublicItem::Function(function) => slice::from_ref(function),
            PublicItem::Static(value) => {
                pending.push(&value.ty);
                &[]
            }
            PublicItem::Const(value) => {
                pending.push(&value.ty);
                &[]
            }
            PublicItem::Type(ty) => {
                pending.extend(ty.fields.iter().map(|field| &field.ty));
                pending.extend(ty.variants.iter().flat_map(|variant| &variant.payload));
                &[]
            }
            PublicItem::Trait(ty) => &ty.methods,
            PublicItem::InherentTable(table) => {
                pending.push(&table.for_type);
                &table.methods
            }
            PublicItem::InterfaceTable(table) => {
                pending.extend([&table.trait_type, &table.for_type]);
                &table.methods
            }
        };
        for function in functions {
            pending.extend(function.signature.params.iter().map(|param| &param.ty));
            pending.push(&function.signature.return_type);
        }
    }
    for layout in structures {
        pending.extend(&layout.arguments);
        pending.extend(layout.fields.iter().map(|field| &field.ty));
    }
    for layout in enums {
        pending.extend(&layout.arguments);
        pending.extend(layout.variants.iter().flat_map(|variant| &variant.payload));
    }
    type_references(pending, cancel)
}

/// Collect external identities recursively without treating ordinary DTO nominals
/// as external storage. Cancellation is checked throughout the traversal.
pub fn type_references<'ty>(
    types: impl IntoIterator<Item = &'ty Ty>,
    cancel: &CancellationToken,
) -> Result<BTreeSet<DefinitionId>, Cancelled> {
    let mut pending: Vec<_> = types.into_iter().collect();
    let mut result = BTreeSet::new();
    while let Some(ty) = pending.pop() {
        cancel.check()?;
        match ty.kind() {
            TyKind::Host(id) => {
                result.insert(id.clone());
            }
            TyKind::Tuple(types) => pending.extend(types),
            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            TyKind::Array(ty) => pending.push(ty),
            TyKind::NativeObject(ty)
            | TyKind::Struct(ty)
            | TyKind::Enum(ty)
            | TyKind::Trait(ty) => {
                pending.extend(&ty.arguments);
                pending.extend(ty.associated_types.values());
            }
            _ => {}
        }
    }
    Ok(result)
}

pub fn validate(
    external_types: &[TypeDeclaration],
    items: &[PublicItem],
    structures: &[StructLayout],
    enums: &[EnumLayout],
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    cancel
        .check()
        .map_err(|_| LayoutValidationError::Cancelled)?;
    let mut ids = BTreeSet::new();
    external::validate(external_types, cancel)?;
    if external_types
        .iter()
        .any(|ty| !ids.insert(ty.declaration.clone()))
    {
        return Err(LayoutValidationError::Invalid);
    }
    let mut required = references(items, structures, enums, cancel)
        .map_err(|_| LayoutValidationError::Cancelled)?;
    required.extend(
        type_references(
            external_types
                .iter()
                .flat_map(|ty| ty.definition.fields.iter().map(|field| &field.ty)),
            cancel,
        )
        .map_err(|_| LayoutValidationError::Cancelled)?,
    );
    if required.iter().all(|id| ids.contains(id)) {
        Ok(())
    } else {
        Err(LayoutValidationError::Invalid)
    }
}

/// Require executable semantic types to use a declared external dependency.
/// Callers validate dependency schemas first; the linked provider check follows.
pub fn references_present<'ty>(
    external_types: &[TypeDeclaration],
    types: impl IntoIterator<Item = &'ty Ty>,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let ids: BTreeSet<_> = external_types
        .iter()
        .map(|ty| ty.declaration.clone())
        .collect();
    Ok(type_references(types, cancel)?
        .iter()
        .all(|id| ids.contains(id)))
}
