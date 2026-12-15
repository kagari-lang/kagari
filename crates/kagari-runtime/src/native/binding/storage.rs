//! Installation-owned identities for concrete Native payloads and sealed Alloc storage.

use std::{any::TypeId, collections::HashMap, sync::Arc};

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind,
    native::{NativeStorageLayout, is_buffer_declaration},
    verify::type_definition_valid,
};
use kagari_types::ty::{Ty, TyKind};
use thiserror::Error;

use crate::{
    heap::storage::native::NativePayload,
    native::{
        managed::{NativeIdentity, native_type},
        payload::NativeData,
    },
};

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

    #[error("Buffer elements cannot store Host handles directly or inside aggregates")]
    UnsupportedBufferElement,
}

#[derive(Debug)]
pub(crate) struct StorageUse {
    ty: Ty,
    rust_type: TypeId,
}

impl StorageUse {
    pub(super) fn managed<T: ReferenceType>() -> Option<Self> {
        Self::resolved::<T>(&T::ty())
    }

    pub(super) fn resolved<T: 'static>(ty: &Ty) -> Option<Self> {
        if !matches!(ty.kind(), TyKind::NativeObject(_)) {
            return None;
        }
        Some(Self {
            ty: ty.clone(),
            rust_type: TypeId::of::<T>(),
        })
    }
}

/// Storage registration owns the type of a fixed traced child. Resolve
/// its marker once for this installation, before any actor can store it.
pub(crate) trait StorageType: NativePayload + NativeIdentity {
    /// Only a checked immutable owner can cross a detached Native boundary.
    const SNAPSHOT: bool = false;

    fn fixed_field_type() -> Option<Ty> {
        None
    }
}

impl<T: NativeData + NativeIdentity> StorageType for T {}

#[derive(Debug)]
struct Registration {
    definition: TypeDef,
    rust_type: TypeId,
    tag: u16,
    fixed_field: Option<Ty>,
    snapshot: bool,
}

/// Images share the installation's exact registrations, so a declaration can
/// disappear and return across reloads without changing its payload tag.
#[derive(Debug, Default)]
pub(crate) struct ManagedStorage {
    payloads: HashMap<DefinitionId, Arc<Registration>>,
    // Root and allocation requests have only a Rust carrier. Keep the
    // reverse map scoped to the same declarations as this image's tags.
    payload_types: HashMap<TypeId, Ty>,
    // Buffer<T> uses typed GC arrays, not a Rust payload or a tag per T.
    buffer: Option<Arc<TypeDef>>,
}

impl ManagedStorage {
    pub(crate) fn is_empty(&self) -> bool {
        self.payloads.is_empty() && self.buffer.is_none()
    }

    pub(crate) fn is_snapshot(&self, id: &DefinitionId) -> bool {
        self.payloads.get(id).is_some_and(|entry| entry.snapshot)
    }

    pub(crate) fn has_buffer(&self) -> bool {
        self.buffer.is_some()
    }

    pub(crate) fn contains(&self, id: &DefinitionId) -> bool {
        self.payloads.contains_key(id) || (self.has_buffer() && is_buffer_declaration(id))
    }

    pub(crate) fn payload_type<T: 'static>(&self) -> Option<Ty> {
        self.payload_types.get(&TypeId::of::<T>()).cloned()
    }

    /// An explicit target can name an absent declaration or a differently
    /// registered carrier. Preserve the distinction when checking its tag.
    pub(crate) fn allocation<T: NativePayload + NativeIdentity>(
        &self,
    ) -> Result<(Ty, u16), NativeStorageFault> {
        let ty = T::exact_type()
            .or_else(|| self.payload_type::<T>())
            .ok_or(NativeStorageFault::Missing)?;
        let tag = self.tag::<T>(&ty)?;
        Ok((ty, tag))
    }

    pub(super) fn admits(&self, usage: &StorageUse) -> bool {
        self.payload(&usage.ty)
            .is_some_and(|entry| entry.rust_type == usage.rust_type)
    }

    /// Exact adapters already checked the Rust identities during admission.
    /// Keep the source ordinal even when scalars and references are interleaved.
    pub(crate) fn payload_tags(&self, params: &[Ty]) -> Box<[Option<u16>]> {
        if self.payloads.is_empty()
            || !params
                .iter()
                .any(|ty| matches!(ty.kind(), TyKind::NativeObject(_)))
        {
            return Box::default();
        }
        params
            .iter()
            .map(|ty| self.payload(ty).map(|entry| entry.tag))
            .collect()
    }

    pub(crate) fn link_type(
        &mut self,
        installed: &Self,
        id: DefinitionId,
        definition: &TypeDef,
    ) -> Result<(), NativeStorageFault> {
        if let Some(registration) = installed.payloads.get(&id) {
            if &registration.definition != definition {
                return Err(NativeStorageFault::Mismatch);
            }
            self.payload_types.insert(
                registration.rust_type,
                installed.payload_types[&registration.rust_type].clone(),
            );
            self.payloads.insert(id, Arc::clone(registration));
        } else if is_buffer_declaration(&id)
            && let Some(buffer) = &installed.buffer
        {
            if buffer.as_ref() != definition {
                return Err(NativeStorageFault::Mismatch);
            }
            self.buffer = Some(Arc::clone(buffer));
        }
        Ok(())
    }

    pub(crate) fn tag<T: NativePayload>(&self, ty: &Ty) -> Result<u16, NativeStorageFault> {
        Ok(self.registered::<T>(ty)?.0)
    }

    pub(crate) fn registered<T: NativePayload>(
        &self,
        ty: &Ty,
    ) -> Result<(u16, Option<&Ty>), NativeStorageFault> {
        let registration = self.payload(ty).ok_or(NativeStorageFault::Missing)?;
        if registration.rust_type != TypeId::of::<T>() {
            return Err(NativeStorageFault::Mismatch);
        }
        Ok((registration.tag, registration.fixed_field.as_ref()))
    }

    fn payload(&self, ty: &Ty) -> Option<&Registration> {
        let TyKind::NativeObject(nominal) = ty.kind() else {
            return None;
        };
        if !nominal.arguments.is_empty() || !nominal.associated_types.is_empty() {
            return None;
        }
        self.payloads.get(&nominal.declaration).map(Arc::as_ref)
    }
}

impl NativeBindings {
    pub(crate) fn bind_storage<T: StorageType>(
        &mut self,
        declaration: &TypeDeclaration,
    ) -> Result<(), NativeStorageFault> {
        if !valid_storage(declaration, &CancellationToken::default()) {
            return Err(NativeStorageFault::InvalidContract);
        }
        let id = &declaration.declaration;
        let ty = native_type::<T>(id).ok_or(NativeStorageFault::Mismatch)?;
        let rust_type = TypeId::of::<T>();
        let payloads = &mut self.storage.payloads;
        if payloads.contains_key(id) || self.storage.payload_types.contains_key(&rust_type) {
            return Err(NativeStorageFault::Duplicate);
        }
        let tag = u16::try_from(payloads.len()).map_err(|_| NativeStorageFault::TagLimit)?;
        self.storage.payload_types.insert(rust_type, ty);
        payloads.insert(
            id.clone(),
            Arc::new(Registration {
                definition: declaration.definition.clone(),
                rust_type,
                tag,
                fixed_field: T::fixed_field_type(),
                snapshot: T::SNAPSHOT,
            }),
        );
        Ok(())
    }

    pub(in crate::native) fn bind_buffer(
        &mut self,
        declaration: &TypeDeclaration,
    ) -> Result<(), NativeStorageFault> {
        if !is_buffer_declaration(&declaration.declaration)
            || !valid_opaque(declaration, &CancellationToken::default())
        {
            return Err(NativeStorageFault::InvalidContract);
        }
        if self.storage.has_buffer() {
            return Err(NativeStorageFault::Duplicate);
        }
        self.storage.buffer = Some(Arc::new(declaration.definition.clone()));
        Ok(())
    }

    pub(crate) fn storage(&self) -> &ManagedStorage {
        &self.storage
    }
}

/// Only closed opaque declarations can be authorized by a Host package.
pub(crate) fn valid_storage(declaration: &TypeDeclaration, cancel: &CancellationToken) -> bool {
    !is_buffer_declaration(&declaration.declaration) && valid_opaque(declaration, cancel)
}

fn valid_opaque(declaration: &TypeDeclaration, cancel: &CancellationToken) -> bool {
    let ty = &declaration.definition;
    // The executable contract owns reserved identities, arity and binder ownership.
    ty.kind == TypeDefKind::NativeStorage(NativeStorageLayout::Opaque)
        && ty.fields.is_empty()
        && type_definition_valid(ty, &declaration.declaration, cancel)
}
