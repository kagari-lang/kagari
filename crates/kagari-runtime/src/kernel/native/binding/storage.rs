//! Installation-local identities for Rust payloads stored inline by `GcHeap`.

use std::{
    any::TypeId,
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
};

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind, native::NativeStorageLayout,
    verify::type_definition_valid,
};
use kagari_types::ty::{Ty, TyKind};
use thiserror::Error;

use crate::kernel::heap::storage::native::NativePayload;

use super::{NativeBindings, ReferenceType};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum NativeStorageFault {
    #[error("unsupported or invalid opaque Native storage declaration")]
    InvalidContract,

    #[error("opaque Native storage is not installed for this declaration")]
    Missing,

    #[error("opaque Native storage declaration or Rust payload type does not match")]
    Mismatch,

    #[error("duplicate opaque Native storage registration")]
    Duplicate,

    #[error("Native payload tag capacity exhausted")]
    TagLimit,
}

#[derive(Debug)]
pub(in crate::kernel) struct StorageUse {
    declaration: DefinitionId,
    rust_type: TypeId,
}

impl StorageUse {
    pub(super) fn managed<T: ReferenceType>() -> Option<Self> {
        let ty = T::ty();
        let TyKind::NativeObject(nominal) = ty.kind() else {
            return None;
        };
        Some(Self {
            declaration: nominal.declaration.clone(),
            rust_type: TypeId::of::<T>(),
        })
    }
}

#[derive(Debug)]
struct Registration {
    definition: TypeDef,
    rust_type: TypeId,
    tag: u16,
}

/// Same immutable registrations in the installation and the image. The image
/// exposes only types whose full declarations were authenticated at link time.
#[derive(Debug, Default)]
pub(in crate::kernel) struct ManagedStorage(HashMap<DefinitionId, Arc<Registration>>);

impl ManagedStorage {
    pub(in crate::kernel) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(in crate::kernel) fn contains(&self, id: &DefinitionId) -> bool {
        self.0.contains_key(id)
    }

    pub(super) fn admits(&self, usage: &StorageUse) -> bool {
        self.0
            .get(&usage.declaration)
            .is_some_and(|entry| entry.rust_type == usage.rust_type)
    }

    pub(in crate::kernel) fn link_type(
        &mut self,
        installed: &Self,
        id: DefinitionId,
        definition: &TypeDef,
    ) -> Result<(), NativeStorageFault> {
        if let Some(registration) = installed.0.get(&id) {
            if &registration.definition != definition {
                return Err(NativeStorageFault::Mismatch);
            }
            self.0.insert(id, Arc::clone(registration));
        }
        Ok(())
    }

    pub(in crate::kernel) fn tag<T: NativePayload>(
        &self,
        ty: &Ty,
    ) -> Result<u16, NativeStorageFault> {
        let TyKind::NativeObject(nominal) = ty.kind() else {
            return Err(NativeStorageFault::Mismatch);
        };
        let registration = self
            .0
            .get(&nominal.declaration)
            .ok_or(NativeStorageFault::Missing)?;
        if !nominal.arguments.is_empty()
            || !nominal.associated_types.is_empty()
            || registration.rust_type != TypeId::of::<T>()
        {
            return Err(NativeStorageFault::Mismatch);
        }
        Ok(registration.tag)
    }

    fn install<T: NativePayload + ReferenceType>(
        &mut self,
        declaration: &TypeDeclaration,
    ) -> Result<(), NativeStorageFault> {
        let id = &declaration.declaration;
        if !opaque_storage(declaration) {
            return Err(NativeStorageFault::InvalidContract);
        }
        let ty = T::ty();
        if !matches!(ty.kind(), TyKind::NativeObject(nominal) if &nominal.declaration == id
            && nominal.arguments.is_empty() && nominal.associated_types.is_empty())
        {
            return Err(NativeStorageFault::Mismatch);
        }
        let next = self.0.len();
        match self.0.entry(id.clone()) {
            Entry::Occupied(_) => Err(NativeStorageFault::Duplicate),
            Entry::Vacant(entry) => {
                let tag = u16::try_from(next).map_err(|_| NativeStorageFault::TagLimit)?;
                entry.insert(Arc::new(Registration {
                    definition: declaration.definition.clone(),
                    rust_type: TypeId::of::<T>(),
                    tag,
                }));
                Ok(())
            }
        }
    }
}

impl NativeBindings {
    pub(in crate::kernel) fn bind_storage<T: NativePayload + ReferenceType>(
        &mut self,
        declaration: &TypeDeclaration,
    ) -> Result<(), NativeStorageFault> {
        self.storage.install::<T>(declaration)
    }

    pub(in crate::kernel) fn storage(&self) -> &ManagedStorage {
        &self.storage
    }
}

pub(in crate::kernel) fn valid_storage(
    declaration: &TypeDeclaration,
    cancel: &CancellationToken,
) -> bool {
    opaque_storage(declaration)
        && type_definition_valid(&declaration.definition, &declaration.declaration, cancel)
}

fn opaque_storage(declaration: &TypeDeclaration) -> bool {
    let ty = &declaration.definition;
    ty.kind == TypeDefKind::NativeStorage(NativeStorageLayout::Opaque)
        && NativeStorageLayout::from_definition(&declaration.declaration)
            == NativeStorageLayout::Opaque
        && ty.fields.is_empty()
        && ty.variants.is_empty()
        && ty.generic_params.is_empty()
        && ty.bounds.is_empty()
}
