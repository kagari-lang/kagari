//! Public metadata and exact struct layout proofs from verified Compact publications.

mod inherent;

use kagari_base::identity::definition::DefinitionId;
use kagari_bytecode::verify::layout::{StoredField, stored_field};
use kagari_exec::{exports::path::PublicPathError, layout::StructFieldLayout};
use kagari_types::{
    callable::Signature,
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use thiserror::Error;

use super::StagedProgram;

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

/// A public struct application selected from a verified export in one lineage.
/// Compatible reloads preserve its exact layout; it owns no code or heap roots.
pub(crate) struct ReflectedStruct {
    lineage: u64,
    ty: Ty,
    fields: Box<[ReflectedField]>,
}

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

impl StagedProgram {
    pub(crate) fn function_metadata(
        &self,
        path: &str,
        arguments: &[Ty],
    ) -> Result<FunctionMetadata, PublicPathError> {
        self.reload
            .facts
            .exports
            .function(&self.reload.root, path, arguments)
            .cloned()
    }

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
        Ok(self.reflected_layout(ty, fields))
    }

    /// Follow public module edges only. A public closed alias also authorizes
    /// its exact target, without granting access to other instantiations.
    pub(crate) fn exported_layout(&self, ty: &Ty) -> Option<ReflectedStruct> {
        let TyKind::Struct(application) = ty.kind() else {
            return None;
        };
        if !self.reload.facts.exports.exposes(ty) {
            return None;
        }
        let fields = self
            .image
            .code
            .descriptors
            .aggregates
            .struct_fields(application)?;
        Some(self.reflected_layout(ty.clone(), fields))
    }

    fn reflected_layout(&self, ty: Ty, fields: &[StructFieldLayout]) -> ReflectedStruct {
        let mut counts = [0; 2];
        let fields = fields
            .iter()
            .filter_map(|field| {
                // Hidden fields still occupy storage in the exact layout.
                let storage = stored_field(
                    &mut counts,
                    &field.ty,
                    &self.image.code.descriptors.packed_enums,
                );
                (field.visibility == Visibility::Public).then(|| ReflectedField {
                    name: field.name.clone(),
                    ty: field.ty.clone(),
                    mutable: field.mutable,
                    storage,
                })
            })
            .collect();
        ReflectedStruct {
            lineage: self.image.code.lineage_id(),
            ty,
            fields,
        }
    }

    fn public_struct_application(
        &self,
        path: &str,
        arguments: &[Ty],
    ) -> Result<(Ty, &[StructFieldLayout]), TypeMetadataError> {
        let types = self
            .reload
            .facts
            .exports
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
        let TyKind::Struct(application) = ty.kind() else {
            return Err(TypeMetadataError::NotStruct);
        };
        let fields = self
            .image
            .code
            .descriptors
            .aggregates
            .struct_fields(application)
            .ok_or(TypeMetadataError::MissingApplication)?;
        Ok((ty, fields))
    }
}
