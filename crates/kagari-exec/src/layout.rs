//! Nominal aggregate layouts used to verify field operands before bytecode emission.

use crate::declarations::{TypeDef, TypeDefKind, verify::DeclarationValidationError};
use crate::exec_types::PublicItem;
use crate::exec_types::identity::last_segment;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    language::binding,
    ty::{Ty, TyKind, substitution::TypeSubstitution},
    variant::VariantShape,
    visibility::Visibility,
};
use std::{
    collections::{HashMap, HashSet},
    slice,
};
mod applications;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EnumLayout {
    pub declaration: DefinitionId,
    pub arguments: Vec<Ty>,
    pub variants: Vec<EnumVariantLayout>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EnumVariantLayout {
    pub reports_failure: bool,
    pub shape: VariantShape,
    pub declaration: DefinitionId,
    pub payload: Vec<Ty>,
}

/// Compare executable instances to validated public declarations after substitution.
pub fn struct_abi_matches(
    layouts: &[StructLayout],
    identity: &ModuleIdentity,
    items: &[PublicItem],
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let templates = public_templates(items, TypeDefKind::Struct, cancel)?;
    for layout in layouts {
        cancel.check()?;
        let declaration = &layout.declaration;
        if declaration.module() != identity {
            continue;
        }
        let Some(template) = last_segment(declaration).and_then(|part| templates.get(part.name))
        else {
            continue;
        };
        if layout.arguments.len() != template.generic_params.len()
            || layout.fields.len() != template.fields.len()
        {
            return Ok(false);
        }
        for (field, abi) in layout.fields.iter().zip(&template.fields) {
            cancel.check()?;
            if field.name != abi.name
                || field.visibility != abi.visibility
                || field.mutable != abi.mutable
                || TypeSubstitution::for_owner(&layout.declaration, &layout.arguments)
                    .apply(&abi.ty, cancel)
                    .ok()
                    .as_ref()
                    != Some(&field.ty)
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub fn enum_abi_matches(
    layouts: &[EnumLayout],
    identity: &ModuleIdentity,
    items: &[PublicItem],
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let templates = public_templates(items, TypeDefKind::Enum, cancel)?;
    let mut instantiated = HashSet::new();
    for layout in layouts {
        cancel.check()?;
        let declaration = &layout.declaration;
        if declaration.module() != identity {
            // Only the defining module carries the Native/Host blueprint.
            if !layout.arguments.iter().all(Ty::is_concrete) {
                return Ok(false);
            }
            continue;
        }
        let Some(template) = last_segment(declaration).and_then(|part| templates.get(part.name))
        else {
            continue;
        };
        instantiated.insert(template.name.as_str());
        if layout.arguments.len() != template.generic_params.len()
            || layout.variants.len() != template.variants.len()
        {
            return Ok(false);
        }
        for (variant, abi) in layout.variants.iter().zip(&template.variants) {
            cancel.check()?;
            if !last_segment(&variant.declaration).is_some_and(|part| part.name == abi.name)
                || variant.shape != abi.shape
                || variant.payload.len() != abi.payload.len()
                || variant.reports_failure != abi.reports_failure
            {
                return Ok(false);
            }
            for (concrete, ty) in variant.payload.iter().zip(&abi.payload) {
                cancel.check()?;
                if TypeSubstitution::for_owner(&layout.declaration, &layout.arguments)
                    .apply(ty, cancel)
                    .ok()
                    .as_ref()
                    != Some(concrete)
                {
                    return Ok(false);
                }
            }
        }
    }
    for template in templates.values() {
        cancel.check()?;
        if template.generic_params.is_empty() && !instantiated.contains(template.name.as_str()) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn public_templates<'a>(
    items: &'a [PublicItem],
    kind: TypeDefKind,
    cancel: &CancellationToken,
) -> Result<HashMap<&'a str, &'a TypeDef>, Cancelled> {
    cancel.check()?;
    let mut templates = HashMap::new();
    for item in items {
        cancel.check()?;
        if let PublicItem::Type(ty) = item
            && ty.kind == kind
        {
            templates.insert(ty.name.as_str(), ty);
        }
    }
    Ok(templates)
}

// A layout may be an imported or private instance with no public template here.
fn result_payloads_valid(layout: &EnumLayout) -> bool {
    let ([ok, err], [success, failure]) = (layout.variants.as_slice(), layout.arguments.as_slice())
    else {
        return false;
    };
    (layout.declaration)
        .child(DefinitionKind::Variant, "Ok", 0)
        .ok()
        == Some(ok.declaration.clone())
        && (layout.declaration)
            .child(DefinitionKind::Variant, "Err", 0)
            .ok()
            == Some(err.declaration.clone())
        && ok.payload.as_slice() == slice::from_ref(success)
        && err.payload.as_slice() == slice::from_ref(failure)
}

/// Check nominal layout shape and concrete layout dependencies. An open enum's
/// payload applications are checked against declarations by the linked verifier.
pub fn validate_enum_layouts(
    layouts: &[EnumLayout],
    structures: &[StructLayout],
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    cancel
        .check()
        .map_err(|_| LayoutValidationError::Cancelled)?;
    if structures.iter().any(|layout| !layout.types_valid(cancel))
        || layouts.iter().any(|layout| !layout.types_valid(cancel))
    {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        return Err(LayoutValidationError::Invalid);
    }
    let structure_templates: HashMap<_, _> = structures
        .iter()
        .filter(|layout| layout.arguments.iter().any(|ty| !ty.is_concrete()))
        .map(|layout| (&layout.declaration, layout))
        .collect();
    for applied in structures {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        if let Some(template) = structure_templates.get(&applied.declaration)
            && template.apply(&applied.arguments, cancel).as_deref() != Some(applied)
        {
            return Err(LayoutValidationError::Invalid);
        }
    }
    let enum_templates: HashMap<_, _> = layouts
        .iter()
        .filter(|layout| layout.arguments.iter().any(|ty| !ty.is_concrete()))
        .map(|layout| (&layout.declaration, layout))
        .collect();
    for applied in layouts {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        if let Some(template) = enum_templates.get(&applied.declaration)
            && template.apply(&applied.arguments, cancel).as_deref() != Some(applied)
        {
            return Err(LayoutValidationError::Invalid);
        }
    }
    let mut pending = structures
        .iter()
        .flat_map(|s| {
            s.arguments
                .iter()
                .chain(s.fields.iter().map(|field| &field.ty))
        })
        .chain(layouts.iter().flat_map(|e| &e.arguments))
        .map(|ty| (ty, false))
        .collect::<Vec<_>>();
    let mut identities = HashSet::new();
    let result = Some(binding::result_declaration());
    for layout in layouts {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let id = &layout.declaration;
        if !top_level(id.clone(), DefinitionKind::Enum, Some(0))
            || !identities.insert((id, &layout.arguments))
        {
            return Err(LayoutValidationError::Invalid);
        }
        let schema = layout.arguments.iter().any(|ty| !ty.is_concrete());
        let is_result = Some(id.clone()) == result;
        if is_result && !result_payloads_valid(layout) {
            return Err(LayoutValidationError::Invalid);
        }
        let mut names = HashSet::new();
        if layout.variants.len() > u32::MAX as usize || layouts.len() > u32::MAX as usize {
            return Err(LayoutValidationError::Limit {
                resource: "enum layout slots",
                limit: u32::MAX as usize,
            });
        }
        for (slot, variant) in layout.variants.iter().enumerate() {
            cancel
                .check()
                .map_err(|_| LayoutValidationError::Cancelled)?;
            let child = &variant.declaration;
            if !variant.shape.valid_for(variant.payload.len())
                || (is_result && variant.shape.labels().is_some())
                || variant.reports_failure != (is_result && slot == 1)
                || (child).parent() != Some(id)
                || !last_segment(child).is_some_and(|p| {
                    p.kind == DefinitionKind::Variant
                        && p.occurrence == 0
                        && !p.name.is_empty()
                        && names.insert(p.name)
                })
            {
                return Err(LayoutValidationError::Invalid);
            }
            pending.extend(variant.payload.iter().map(|ty| (ty, schema)));
        }
    }
    while let Some((ty, schema)) = pending.pop() {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;

        match ty.kind() {
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {
                return Err(LayoutValidationError::Invalid);
            }
            TyKind::Projection { .. } | TyKind::SelfType(_) => {
                return Err(LayoutValidationError::Invalid);
            }

            TyKind::Builtin(_) | TyKind::Host(_) | TyKind::Parameter(_) => {}
            TyKind::Tuple(types) => pending.extend(types.iter().map(|ty| (ty, schema))),
            TyKind::Function { params, result } => {
                pending.extend(params.iter().map(|ty| (ty, schema)));
                pending.push((result, schema));
            }
            TyKind::Array(ty) | TyKind::Range(ty, _) => pending.push((ty, schema)),

            TyKind::Struct(instance)
            | TyKind::NativeObject(instance)
            | TyKind::Enum(instance)
            | TyKind::Trait(instance) => {
                pending.extend(
                    instance
                        .arguments
                        .iter()
                        .chain(instance.associated_types.values())
                        .map(|ty| (ty, schema)),
                );
                let id = &instance.declaration;
                let kind = match ty.kind() {
                    TyKind::Struct(_) => DefinitionKind::Struct,
                    TyKind::NativeObject(_) => DefinitionKind::NativeType,
                    TyKind::Enum(_) => DefinitionKind::Enum,
                    _ => DefinitionKind::Trait,
                };
                if !top_level(id.clone(), kind, None) {
                    return Err(LayoutValidationError::Invalid);
                }
                // An open payload application belongs to the enum's declaration, not
                // its executable layout closure. Its exact declaration and arity are
                // checked when linking, even when no matching runtime layout is emitted.
                let concrete = ty.is_concrete();
                if schema && !concrete {
                    continue;
                }
                if (kind == DefinitionKind::Struct
                    && !structures.iter().any(|layout| {
                        &layout.declaration == id
                            && (layout.arguments == instance.arguments
                                || (!concrete && layout.accepts(&instance.arguments)))
                    }))
                    || (kind == DefinitionKind::Enum
                        && !layouts.iter().any(|layout| {
                            &layout.declaration == id
                                && (layout.arguments == instance.arguments
                                    || (!concrete && layout.accepts(&instance.arguments)))
                        }))
                {
                    return Err(LayoutValidationError::Invalid);
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StructLayout {
    pub declaration: DefinitionId,
    pub arguments: Vec<Ty>,
    pub fields: Vec<StructFieldLayout>,
}

impl StructLayout {
    pub fn name(&self) -> Option<&str> {
        self.declaration.name()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StructFieldLayout {
    pub visibility: Visibility,
    pub declaration: DefinitionId,
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutValidationError {
    Invalid,
    Limit {
        resource: &'static str,
        limit: usize,
    },
    Cancelled,
}

pub fn validate_layouts(
    layouts: &[StructLayout],
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    let limit = |count: usize, resource| {
        if count <= u32::MAX as usize {
            Ok(())
        } else {
            Err(LayoutValidationError::Limit {
                resource,
                limit: u32::MAX as usize,
            })
        }
    };
    cancel
        .check()
        .map_err(|_| LayoutValidationError::Cancelled)?;
    limit(layouts.len(), "struct layouts")?;
    let mut identities = HashSet::new();
    let mut field_count = 0usize;
    for structure in layouts {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let id = &structure.declaration;
        if !top_level(id.clone(), DefinitionKind::Struct, Some(0))
            || !identities.insert((id, &structure.arguments))
        {
            return Err(LayoutValidationError::Invalid);
        }
        field_count = field_count
            .checked_add(structure.fields.len())
            .ok_or(LayoutValidationError::Invalid)?;
        limit(field_count, "struct fields")?;
        let mut names = HashSet::new();
        for field in &structure.fields {
            cancel
                .check()
                .map_err(|_| LayoutValidationError::Cancelled)?;
            let field_id = &field.declaration;
            if (field_id).parent() != Some(id)
                || !last_segment(field_id).is_some_and(|part| {
                    part.kind == DefinitionKind::Field
                        && part.occurrence == 0
                        && part.name == field.name
                })
                || field.name.is_empty()
                || !names.insert(&field.name)
            {
                return Err(LayoutValidationError::Invalid);
            }
        }
    }
    Ok(())
}

fn top_level(id: DefinitionId, kind: DefinitionKind, occurrence: Option<u32>) -> bool {
    {
        let view = &id;
        view.depth() == 1
            && !view.module().package().as_str().is_empty()
            && !view.module().segments().any(str::is_empty)
            && last_segment(view).is_some_and(|part| {
                part.kind == kind
                    && occurrence.is_none_or(|value| part.occurrence == value)
                    && !part.name.is_empty()
            })
    }
}

mod references;

impl From<DeclarationValidationError> for LayoutValidationError {
    fn from(error: DeclarationValidationError) -> Self {
        match error {
            DeclarationValidationError::Invalid => Self::Invalid,
            DeclarationValidationError::Cancelled => Self::Cancelled,
        }
    }
}

#[doc(hidden)]
pub mod wire;
