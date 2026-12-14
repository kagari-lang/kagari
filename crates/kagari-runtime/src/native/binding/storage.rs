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

use crate::{heap::storage::native::NativePayload, native::payload::NativeData};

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

/// Storage registration owns the type of a fixed traced child. Resolve
/// its marker once for this installation, before any actor can store it.
pub(crate) trait StorageType: NativePayload + ReferenceType {
    fn fixed_field_type() -> Option<Ty> {
        None
    }
}

impl<T: NativeData + ReferenceType> StorageType for T {}

#[derive(Debug)]
struct Registration {
    definition: TypeDef,
    rust_type: TypeId,
    tag: u16,
    fixed_field: Option<Ty>,
}

/// Images share the installation's exact registrations, so a declaration can
/// disappear and return across reloads without changing its payload tag.
#[derive(Debug, Default)]
pub(crate) struct ManagedStorage {
    payloads: HashMap<DefinitionId, Arc<Registration>>,
    // Buffer<T> uses typed GC arrays, not a Rust payload or a tag per T.
    buffer: Option<Arc<TypeDef>>,
}

impl ManagedStorage {
    pub(crate) fn is_empty(&self) -> bool {
        self.payloads.is_empty() && self.buffer.is_none()
    }

    pub(crate) fn has_buffer(&self) -> bool {
        self.buffer.is_some()
    }

    pub(crate) fn contains(&self, id: &DefinitionId) -> bool {
        self.payloads.contains_key(id) || (self.has_buffer() && is_buffer_declaration(id))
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
        if !matches!(T::ty().kind(), TyKind::NativeObject(nominal) if &nominal.declaration == id
            && nominal.arguments.is_empty() && nominal.associated_types.is_empty())
        {
            return Err(NativeStorageFault::Mismatch);
        }
        let payloads = &mut self.storage.payloads;
        if payloads.contains_key(id) {
            return Err(NativeStorageFault::Duplicate);
        }
        let tag = u16::try_from(payloads.len()).map_err(|_| NativeStorageFault::TagLimit)?;
        payloads.insert(
            id.clone(),
            Arc::new(Registration {
                definition: declaration.definition.clone(),
                rust_type: TypeId::of::<T>(),
                tag,
                fixed_field: T::fixed_field_type(),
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
