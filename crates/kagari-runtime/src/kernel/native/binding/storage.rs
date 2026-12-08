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
    ty: Ty,
    rust_type: TypeId,
}

impl StorageUse {
    pub(super) fn managed<T: ReferenceType>() -> Option<Self> {
        let ty = T::ty();
        if !matches!(ty.kind(), TyKind::NativeObject(_)) {
            return None;
        }
        Some(Self {
            ty,
            rust_type: TypeId::of::<T>(),
        })
    }
}

#[derive(Debug)]
struct Registration {
    rust_type: TypeId,
    tag: u16,
}

#[derive(Debug)]
struct RegisteredDeclaration {
    definition: TypeDef,
    applications: Applications,
}

#[derive(Debug)]
enum Applications {
    Monomorphic(Registration),
    Generic(HashMap<Ty, Registration>),
}

/// Same immutable registrations in the installation and the image. The image
/// exposes only types whose full declarations were authenticated at link time.
#[derive(Debug, Default)]
pub(in crate::kernel) struct ManagedStorage {
    declarations: HashMap<DefinitionId, Arc<RegisteredDeclaration>>,
    next_tag: usize,
}

impl ManagedStorage {
    pub(in crate::kernel) fn is_empty(&self) -> bool {
        self.declarations.is_empty()
    }

    pub(in crate::kernel) fn contains(&self, id: &DefinitionId) -> bool {
        self.declarations.contains_key(id)
    }

    pub(super) fn admits(&self, usage: &StorageUse) -> bool {
        self.application(&usage.ty)
            .is_some_and(|entry| entry.rust_type == usage.rust_type)
    }

    pub(in crate::kernel) fn link_type(
        &mut self,
        installed: &Self,
        id: DefinitionId,
        definition: &TypeDef,
    ) -> Result<(), NativeStorageFault> {
        if let Some(registration) = installed.declarations.get(&id) {
            if &registration.definition != definition {
                return Err(NativeStorageFault::Mismatch);
            }
            self.declarations.insert(id, Arc::clone(registration));
        }
        Ok(())
    }

    pub(in crate::kernel) fn tag<T: NativePayload>(
        &self,
        ty: &Ty,
    ) -> Result<u16, NativeStorageFault> {
        let registration = self.application(ty).ok_or(NativeStorageFault::Missing)?;
        if registration.rust_type != TypeId::of::<T>() {
            return Err(NativeStorageFault::Mismatch);
        }
        Ok(registration.tag)
    }

    fn application(&self, ty: &Ty) -> Option<&Registration> {
        let TyKind::NativeObject(nominal) = ty.kind() else {
            return None;
        };
        let declaration = self.declarations.get(&nominal.declaration)?;
        match &declaration.applications {
            Applications::Monomorphic(registration) => (nominal.arguments.is_empty()
                && nominal.associated_types.is_empty())
            .then_some(registration),
            Applications::Generic(applications) => applications.get(ty),
        }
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
            && nominal.arguments.len() == declaration.definition.generic_params.len()
            && nominal.associated_types.is_empty() && ty.is_concrete())
        {
            return Err(NativeStorageFault::Mismatch);
        }
        let rust_type = TypeId::of::<T>();
        let tag = u16::try_from(self.next_tag).map_err(|_| NativeStorageFault::TagLimit)?;
        let registration = Registration { rust_type, tag };
        match self.declarations.entry(id.clone()) {
            Entry::Occupied(mut owner) => {
                let owner = Arc::get_mut(owner.get_mut())
                    .expect("installation owns the declaration before linking");
                if owner.definition != declaration.definition {
                    return Err(NativeStorageFault::Mismatch);
                }
                let Applications::Generic(applications) = &mut owner.applications else {
                    return Err(NativeStorageFault::Duplicate);
                };
                if applications
                    .values()
                    .any(|registration| registration.rust_type == rust_type)
                {
                    return Err(NativeStorageFault::Duplicate);
                }
                match applications.entry(ty) {
                    Entry::Occupied(_) => return Err(NativeStorageFault::Duplicate),
                    Entry::Vacant(application) => {
                        application.insert(registration);
                    }
                }
            }
            Entry::Vacant(owner) => {
                let applications = if declaration.definition.generic_params.is_empty() {
                    Applications::Monomorphic(registration)
                } else {
                    Applications::Generic([(ty, registration)].into())
                };
                owner.insert(Arc::new(RegisteredDeclaration {
                    definition: declaration.definition.clone(),
                    applications,
                }));
            }
        }
        self.next_tag += 1;
        Ok(())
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
}
