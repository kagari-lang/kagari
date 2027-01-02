//! Public metadata and exact struct layout proofs from verified Compact publications.

mod inherent;

use std::sync::Arc;

use kagari_base::identity::definition::DefinitionId;
use kagari_bytecode::{
    patch::exports::Exports,
    verify::layout::{StoredField, stored_field},
};
use kagari_exec::{exports::path::PublicPathError, layout::StructFieldLayout};
use kagari_types::{
    callable::Signature,
    language::binding::result_declaration,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use thiserror::Error;

use super::{ProgramImage, Published};

/// One exported application. Descriptive labels may be absent after stripping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionMetadata {
    pub declaration: DefinitionId,
    pub arguments: Vec<Ty>,
    pub name: Option<String>,
    pub parameters: Vec<Option<String>>,
    pub signature: Signature,
}

/// The normalized application and instantiated public fields. Field mutability
/// describes the declaration; it grants no access to a runtime value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeMetadata {
    pub ty: Ty,
    pub fields: Vec<StructFieldLayout>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum TypeMetadataError {
    #[error("public type path lookup failed: {0:?}")]
    Path(PublicPathError),

    #[error("public type is not a script struct")]
    NotStruct,

    #[error("expected {expected} type arguments, got {actual}")]
    Arity { expected: usize, actual: usize },

    #[error("type arguments must be concrete")]
    NonConcrete,

    #[error("no verified Compact layout for the requested struct application")]
    MissingApplication,
}

/// Only the selected entry's public layouts travel with a detached outcome.
/// A later publication may expose a previously private type.
#[derive(Clone, Debug)]
pub(crate) struct EntryType {
    pub(crate) declared: Ty,
    pub(crate) layout: Option<Arc<ReflectedStruct>>,
    pub(crate) error_layout: Option<Arc<ReflectedStruct>>,
}

pub(crate) fn core_result(ty: &Ty) -> Option<&NominalTy> {
    match ty.kind() {
        TyKind::Enum(nominal) if nominal.declaration == result_declaration() => Some(nominal),
        _ => None,
    }
}

/// A public struct application selected from a verified export in one lineage.
/// Compatible reloads preserve its exact layout; it owns no code or heap roots.
#[derive(Debug)]
pub(crate) struct ReflectedStruct {
    lineage: u64,
    ty: Ty,
    fields: Box<[ReflectedField]>,
    // Persistent name maps only. Resolve nested applications lazily, including
    // recursive fields, without gaining visibility from later publications.
    nested_exports: Option<Exports>,
}

#[derive(Debug)]
pub(crate) struct ReflectedField {
    name: String,
    pub(crate) ty: Ty,
    pub(crate) mutable: bool,
    pub(crate) storage: StoredField,
}

/// A public field selected by name or a position checked by a binding.
pub(crate) enum FieldSelection<'a> {
    Name(&'a str),
    Bound(usize),
}

impl ReflectedStruct {
    pub(crate) fn lineage(&self) -> u64 {
        self.lineage
    }

    pub(crate) fn ty(&self) -> &Ty {
        &self.ty
    }

    pub(crate) fn nested_layout(&self, image: &ProgramImage, ty: &Ty) -> Option<Arc<Self>> {
        let build = image.exported_layout(self.nested_exports.as_ref()?, ty)?;
        Some(Arc::new(build()))
    }

    pub(crate) fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|field| field.name == name)
    }

    pub(crate) fn field(&self, selection: FieldSelection<'_>) -> Option<&ReflectedField> {
        let index = match selection {
            FieldSelection::Name(name) => self.field_index(name)?,
            FieldSelection::Bound(index) => index,
        };
        self.fields.get(index)
    }
}

impl Published {
    pub(crate) fn public_type(
        &self,
        path: &str,
        arguments: &[Ty],
    ) -> Result<TypeMetadata, TypeMetadataError> {
        let (ty, fields) = self.public_struct_application(path, arguments)?;
        let fields = fields
            .iter()
            .filter(|field| field.visibility == Visibility::Public)
            .cloned()
            .collect();
        Ok(TypeMetadata { ty, fields })
    }

    pub(crate) fn reflected_struct(
        &self,
        path: &str,
        arguments: &[Ty],
    ) -> Result<ReflectedStruct, TypeMetadataError> {
        let (ty, fields) = self.public_struct_application(path, arguments)?;
        Ok(self
            .revision
            .code
            .reflected_layout(self.reload.catalog.exports(), ty, fields))
    }

    /// Follow public module edges only. A public closed alias also authorizes
    /// its exact target, without granting access to other instantiations.
    /// Only results need a field map. Dynamic parameter binding checks the
    /// same access and application without building an unused map.
    pub(crate) fn exported_layout<'a>(
        &'a self,
        ty: &'a Ty,
    ) -> Option<impl FnOnce() -> ReflectedStruct + 'a> {
        self.revision
            .code
            .exported_layout(self.reload.catalog.exports(), ty)
    }
}

impl ProgramImage {
    pub(super) fn entry_type(&self, exports: &Exports, ty: &Ty) -> EntryType {
        let layout = |ty: &Ty| {
            self.exported_layout(exports, ty)
                .map(|build| Arc::new(build()))
        };
        let (layout, error_layout) = match core_result(ty).map(|result| result.arguments.as_slice())
        {
            Some([ok, err]) => (layout(ok), layout(err)),
            _ => (layout(ty), None),
        };
        EntryType {
            declared: ty.clone(),
            layout,
            error_layout,
        }
    }

    fn exported_layout<'a>(
        &'a self,
        exports: &'a Exports,
        ty: &'a Ty,
    ) -> Option<impl FnOnce() -> ReflectedStruct + 'a> {
        let (TyKind::Struct(application) | TyKind::ValueStruct(application)) = ty.kind() else {
            return None;
        };
        if !exports.exposes(ty) {
            return None;
        }
        let fields = self.descriptors.aggregates.struct_fields(application)?;
        Some(move || self.reflected_layout(exports, ty.clone(), fields))
    }

    fn reflected_layout(
        &self,
        exports: &Exports,
        ty: Ty,
        fields: &[StructFieldLayout],
    ) -> ReflectedStruct {
        let mut counts = [0; 2];
        let fields: Box<[ReflectedField]> = fields
            .iter()
            .filter_map(|field| {
                // Hidden fields still occupy storage in the exact layout.
                let storage =
                    stored_field(&mut counts, &field.ty, &self.descriptors.storage_layouts);
                (field.visibility == Visibility::Public).then(|| ReflectedField {
                    name: field.name.clone(),
                    ty: field.ty.clone(),
                    mutable: field.mutable,
                    storage,
                })
            })
            .collect();
        ReflectedStruct {
            lineage: self.lineage_id(),
            ty,
            nested_exports: fields
                .iter()
                .any(|field| matches!(field.ty.kind(), TyKind::Struct(_) | TyKind::ValueStruct(_)))
                .then(|| exports.clone()),
            fields,
        }
    }
}

impl Published {
    fn public_struct_application(
        &self,
        path: &str,
        arguments: &[Ty],
    ) -> Result<(Ty, &[StructFieldLayout]), TypeMetadataError> {
        let types = self
            .reload
            .catalog
            .exports()
            .types(&self.reload.root, path)
            .map_err(TypeMetadataError::Path)?;
        if !types.keys().any(|args| args.len() == arguments.len()) {
            let expected = types
                .keys()
                .next()
                .ok_or(TypeMetadataError::MissingApplication)?
                .len();
            return Err(TypeMetadataError::Arity {
                expected,
                actual: arguments.len(),
            });
        }
        if arguments.iter().any(|ty| !ty.is_concrete()) {
            return Err(TypeMetadataError::NonConcrete);
        }
        let ty = types
            .get(arguments)
            .ok_or(TypeMetadataError::MissingApplication)?
            .clone();
        let (TyKind::Struct(application) | TyKind::ValueStruct(application)) = ty.kind() else {
            return Err(TypeMetadataError::NotStruct);
        };
        let fields = self
            .revision
            .code
            .descriptors
            .aggregates
            .struct_fields(application)
            .ok_or(TypeMetadataError::MissingApplication)?;
        Ok((ty, fields))
    }
}
