//! Apply semantic declaration checks to a linked executable closure.
use crate::declarations::{
    FnDecl, NativeDeclaration, TraitDef, TypeDeclaration, TypeDef, TypeDefKind,
    applications::ApplicationValidator,
};
use crate::{
    exec_types::{
        PublicItem, TraitContract,
        named::{NamedContract, NamedDeclaration},
    },
    layout::{EnumLayout, StructLayout},
    slots::FunctionTypeFacts,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::ty::{GenericParam, Ty, substitution::TypeTransformError};

mod dynamic;

pub fn validate_declarations<'declaration, F, G>(
    validator: &ApplicationValidator<'_, F, G>,
    module: &ModuleIdentity,
    items: &[PublicItem],
    private: &[TraitContract],
    private_types: &[TypeDeclaration],
    named: &[NamedDeclaration],
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    for item in items {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        match item {
            PublicItem::Function(function) => validate_function(validator, function, cancel)?,
            PublicItem::Static(value) => validate_types(validator, [&value.ty], cancel)?,
            PublicItem::Const(value) => validate_types(validator, [&value.ty], cancel)?,
            PublicItem::Type(record) => validate_type_definition(validator, record, cancel)?,
            PublicItem::Trait(record) => {
                let owner = DefinitionId::root(module.clone())
                    .and_then(|root| root.child(DefinitionKind::Trait, &record.name, 0))
                    .map_err(|_| TypeTransformError::InvalidContract)?;
                validate_trait(validator, record, &owner, cancel)?;
            }
            PublicItem::InherentTable(table) => {
                validate_types(validator, [&table.for_type], cancel)?;
                validator.bounds(&table.bounds)?;
                for method in &table.methods {
                    validate_function_in(validator, method, &table.generic_params, None, cancel)?;
                }
            }
            PublicItem::InterfaceTable(table) => {
                validate_types(validator, [&table.for_type], cancel)?;
                validator.validate_type(&table.trait_type)?;
                validator.bounds(&table.bounds)?;
                for method in &table.methods {
                    validate_function_in(validator, method, &table.generic_params, None, cancel)?;
                }
                validate_types(
                    validator,
                    table.associated_consts.iter().map(|member| &member.ty),
                    cancel,
                )?;
                for family in &table.associated_type_families {
                    validate_types(validator, [&family.value], cancel)?;
                    validator.bounds(&family.bounds)?;
                }
            }
        }
    }
    for record in named {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        match &record.contract {
            NamedContract::Function(function) => validate_function_in(
                validator,
                function,
                &[],
                enclosing_trait(&record.declaration),
                cancel,
            )?,
            NamedContract::Constant(value) => validate_types(validator, [&value.ty], cancel)?,
            NamedContract::Alias(value) => {
                validator.bounds(&value.bounds)?;
                validate_types(validator, [&value.target], cancel)?;
            }
            NamedContract::Implementation(value) => {
                validator.bounds(&value.bounds)?;
                validate_types(validator, [&value.receiver], cancel)?;
                if let Some(ty) = &value.trait_type {
                    validator.validate_type(ty)?;
                }
            }
        }
    }
    for record in private_types {
        validate_type_definition(validator, &record.definition, cancel)?;
    }
    for record in private {
        validate_trait(validator, &record.abi, &record.declaration, cancel)?;
    }
    Ok(())
}

fn validate_type_definition<'declaration, F, G>(
    validator: &ApplicationValidator<'_, F, G>,
    record: &TypeDef,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    validator.bounds(&record.bounds)?;
    validate_types(
        validator,
        record
            .fields
            .iter()
            .map(|field| &field.ty)
            .chain(record.variants.iter().flat_map(|variant| &variant.payload)),
        cancel,
    )
}

/// Check actual value types; trait applications in bounds and impl headers use
/// the declaration validator directly and need not be dynamically compatible.
pub fn validate_types<'ty, 'declaration, F, G>(
    validator: &ApplicationValidator<'_, F, G>,
    types: impl IntoIterator<Item = &'ty Ty>,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    for ty in types {
        validator.validate_type(ty)?;
        dynamic::validate(
            [ty],
            &|id| validator.trait_declaration(id),
            validator.proofs,
            cancel,
        )?;
    }
    Ok(())
}

pub fn validate_native_declaration<'declaration, F, G>(
    validator: &ApplicationValidator<'_, F, G>,
    declaration: &NativeDeclaration,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    validate_function_in(
        validator,
        &declaration.function,
        &[],
        declaration
            .declaration
            .parent()
            .filter(|owner| owner.kind() == Some(DefinitionKind::Trait)),
        cancel,
    )?;
    for required in &declaration.callable_requirements {
        validator.validate_type(&required.receiver)?;
        validator.trait_application(&required.interface)?;
        validator.types(&required.arguments)?;
    }
    Ok(())
}

fn enclosing_trait(mut declaration: &DefinitionId) -> Option<&DefinitionId> {
    while let Some(parent) = declaration.parent() {
        if parent.kind() == Some(DefinitionKind::Trait) {
            return Some(parent);
        }
        declaration = parent;
    }
    None
}

pub(crate) fn validate_function<'declaration, F, G>(
    validator: &ApplicationValidator<'_, F, G>,
    function: &FnDecl,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    validate_function_in(validator, function, &[], None, cancel)
}

fn validate_function_in<'declaration, F, G>(
    validator: &ApplicationValidator<'_, F, G>,
    function: &FnDecl,
    outer: &[GenericParam],
    self_owner: Option<&DefinitionId>,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    validator.function(function)?;
    dynamic::validate_declared(
        function
            .signature
            .params
            .iter()
            .map(|param| &param.ty)
            .chain([&function.signature.return_type]),
        outer.iter().chain(&function.signature.generic_params),
        self_owner,
        &|id| validator.trait_declaration(id),
        validator.proofs,
        cancel,
    )
}

fn validate_trait<'declaration, F, G>(
    validator: &ApplicationValidator<'_, F, G>,
    record: &TraitDef,
    owner: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    validator.trait_definition(record)?;
    for method in &record.methods {
        validate_function_in(
            validator,
            method,
            &record.generic_params,
            Some(owner),
            cancel,
        )?;
    }
    validate_types(
        validator,
        record.associated_consts.iter().map(|member| &member.ty),
        cancel,
    )
}

pub fn validate_layouts<'declaration, F, G>(
    validator: &ApplicationValidator<'_, F, G>,
    structures: &[StructLayout],
    enumerations: &[EnumLayout],
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    dynamic::validate(
        structures
            .iter()
            .flat_map(|layout| layout.fields.iter().map(|field| &field.ty))
            .chain(
                enumerations
                    .iter()
                    .flat_map(|layout| layout.variants.iter().flat_map(|variant| &variant.payload)),
            ),
        &|id| validator.trait_declaration(id),
        validator.proofs,
        cancel,
    )?;
    for layout in structures {
        validator.types(&layout.arguments)?;
        validator.types(layout.fields.iter().map(|field| &field.ty))?;
    }
    for layout in enumerations {
        validator.types(&layout.arguments)?;
        validator.types(layout.variants.iter().flat_map(|variant| &variant.payload))?;
    }
    Ok(())
}

pub fn validate_slots<'declaration, F, G>(
    validator: &ApplicationValidator<'_, F, G>,
    slots: &impl FunctionTypeFacts,
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError>
where
    F: Fn(&DefinitionId) -> Option<&'declaration TraitDef>,
    G: Fn(&DefinitionId) -> Option<(TypeDefKind, usize)>,
{
    if let Some(required) = slots.protocol_adapter() {
        validator.validate_type(&required.receiver)?;
        validator.trait_application_contract(&required.interface)?;
        validator.types(&required.arguments)?;
    }
    dynamic::validate(
        slots
            .params()
            .values()
            .chain(slots.result())
            .chain(slots.value_types()),
        &|id| validator.trait_declaration(id),
        validator.proofs,
        cancel,
    )?;
    validator.types(
        slots
            .params()
            .values()
            .chain(slots.result())
            .chain(slots.value_types()),
    )
}
#[cfg(test)]
mod tests;
