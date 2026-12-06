//! Nominal host dependencies include signatures and layouts, even without a call.

use crate::declarations::{FnDecl, NativeDeclaration, TypeDeclaration};
use crate::{
    exec_types::{
        PublicItem,
        named::{NamedContract, NamedDeclaration},
    },
    layout::{EnumLayout, LayoutValidationError, StructLayout},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_types::ty::{Ty, TyKind};
use std::{collections::BTreeSet, slice};

pub mod external;

/// An unused explicit operation must still be an ordinary declared function or
/// a method of a concrete inherent impl for the root (never a trait default).
/// The Native template is the only record that owns its operation.
pub fn validate_path_operations(
    declarations: &[NativeDeclaration],
    named: &[NamedDeclaration],
    schemas: &[TypeDeclaration],
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    for declaration in declarations {
        let Some(operation) = &declaration.path_operation else {
            continue;
        };
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        declaration
            .validate_path_operation(schemas)
            .map_err(|_| LayoutValidationError::Invalid)?;
        let lookup = |id: &DefinitionId| {
            named
                .iter()
                .find(|item| &item.declaration == id)
                .map(|item| &item.contract)
        };
        if !matches!(lookup(&declaration.declaration), Some(NamedContract::Function(function)) if function == &declaration.function)
        {
            return Err(LayoutValidationError::Invalid);
        }
        let parent = (declaration.declaration)
            .parent()
            .ok_or(LayoutValidationError::Invalid)?;
        if !parent.is_root() {
            let Some(NamedContract::Implementation(header)) = lookup(parent) else {
                return Err(LayoutValidationError::Invalid);
            };
            if header.trait_type.is_some()
                || !header.generic_params.is_empty()
                || !header.bounds.is_empty()
                || header.receiver != Ty::host(operation.path.root.clone())
            {
                return Err(LayoutValidationError::Invalid);
            }
        }
    }
    Ok(())
}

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
