//! Public metadata and exact struct layout proofs from verified Compact publications.

mod inherent;

use std::collections::HashSet;

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::program::SlotBank;
use kagari_bytecode::verify::layout::field_position;
use kagari_exec::{
    declarations::TypeDefKind,
    exec_types::{PublicItem, named::NamedContract},
    exports::{
        TypeExport,
        path::{PublicPathError, PublicPathKind, PublicPathTarget},
    },
    layout::StructFieldLayout,
};
use kagari_types::{
    declaration::FnSignatureCore,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use thiserror::Error;

use super::StagedProgram;

/// The authored target and signature, not the spelling of the public path or a call slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionMetadata {
    pub declaration: DefinitionId,
    pub signature: FnSignatureCore,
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

    #[error("open type aliases are not supported by Compact metadata")]
    OpenAlias,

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
    pub(crate) bank: SlotBank,
    pub(crate) offset: usize,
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
    ) -> Result<FunctionMetadata, PublicPathError> {
        let PublicPathTarget::Function(id) = self.public_path(path, PublicPathKind::Function)?
        else {
            return Err(PublicPathError::InvalidGraph);
        };
        let owner = self
            .reload
            .facts
            .module_contract(id.module())
            .ok_or(PublicPathError::InvalidGraph)?;
        let signature = owner
            .named_declarations
            .iter()
            .find_map(|record| match &record.contract {
                NamedContract::Function(function) if &record.declaration == id => {
                    Some(function.signature.clone())
                }
                _ => None,
            })
            .ok_or(PublicPathError::InvalidGraph)?;
        Ok(FunctionMetadata {
            declaration: id.clone(),
            signature,
        })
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
        let graph = self.reload.facts.exports();
        let mut pending = vec![&self.reload.root];
        let mut visited = HashSet::new();
        while let Some(module) = pending.pop() {
            if !visited.insert(module) {
                continue;
            }
            let namespace = graph.namespaces.get(module)?;
            if namespace.types.values().any(|export| match export {
                TypeExport::Declaration(id) => id == &application.declaration,
                TypeExport::Closed(target) => target == ty,
                TypeExport::OpenAlias { .. } => false,
            }) {
                let fields = self.image.code.aggregates.struct_fields(application)?;
                return Some(self.reflected_layout(ty.clone(), fields));
            }
            pending.extend(namespace.modules.values());
        }
        None
    }

    fn reflected_layout(&self, ty: Ty, fields: &[StructFieldLayout]) -> ReflectedStruct {
        let mut counts = [0; 2];
        let fields = fields
            .iter()
            .filter_map(|field| {
                // Hidden fields still occupy storage in the exact layout.
                let (bank, offset) = field_position(&mut counts, &field.ty);
                (field.visibility == Visibility::Public).then(|| ReflectedField {
                    name: field.name.clone(),
                    ty: field.ty.clone(),
                    mutable: field.mutable,
                    bank,
                    offset,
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
        let invalid = TypeMetadataError::Path(PublicPathError::InvalidGraph);
        let PublicPathTarget::Type(export) = self
            .public_path(path, PublicPathKind::Type)
            .map_err(TypeMetadataError::Path)?
        else {
            return Err(invalid);
        };
        let ty = match export {
            TypeExport::Declaration(id) => {
                check_arity(self.struct_arity(id)?, arguments.len())?;
                if arguments.iter().any(|ty| !ty.is_concrete()) {
                    return Err(TypeMetadataError::NonConcrete);
                }
                Ty::structure(NominalTy {
                    declaration: id.clone(),
                    arguments: arguments.to_vec(),
                    associated_types: Default::default(),
                })
            }
            TypeExport::Closed(ty) => {
                check_arity(0, arguments.len())?;
                ty.clone()
            }
            TypeExport::OpenAlias { .. } => return Err(TypeMetadataError::OpenAlias),
        };
        let TyKind::Struct(application) = ty.kind() else {
            return Err(TypeMetadataError::NotStruct);
        };
        // Exact cache membership proves the argument vector and its bounds were
        // verified for this application. An open declaration is not a layout.
        let fields = self
            .image
            .code
            .aggregates
            .struct_fields(application)
            .ok_or(TypeMetadataError::MissingApplication)?;
        Ok((ty, fields))
    }

    fn public_path(
        &self,
        path: &str,
        kind: PublicPathKind,
    ) -> Result<PublicPathTarget<'_>, PublicPathError> {
        self.reload
            .facts
            .exports()
            .resolve_public_path(&self.reload.root, path, kind)
    }

    fn struct_arity(&self, id: &DefinitionId) -> Result<usize, TypeMetadataError> {
        if id.kind() != Some(DefinitionKind::Struct) {
            return Err(TypeMetadataError::NotStruct);
        }
        self.reload
            .facts
            .module_contract(id.module())
            .and_then(|contract| {
                contract.public_items.iter().find_map(|item| match item {
                    PublicItem::Type(record)
                        if record.kind == TypeDefKind::Struct
                            && id.name() == Some(record.name.as_str()) =>
                    {
                        Some(record.generic_params.len())
                    }
                    _ => None,
                })
            })
            .ok_or(TypeMetadataError::Path(PublicPathError::InvalidGraph))
    }
}

fn check_arity(expected: usize, actual: usize) -> Result<(), TypeMetadataError> {
    if expected == actual {
        Ok(())
    } else {
        Err(TypeMetadataError::Arity { expected, actual })
    }
}
