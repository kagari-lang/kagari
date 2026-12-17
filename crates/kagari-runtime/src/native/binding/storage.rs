//! Installation-owned identities for concrete Native payloads and sealed Alloc storage.

use std::{
    any::TypeId,
    collections::{HashMap, HashSet, hash_map::Entry},
    sync::Arc,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind,
        native::{NativeStorageLayout, is_buffer_declaration},
        verify::type_definition_valid,
    },
    layout::storage::PackedEnum,
};
use kagari_types::ty::{Ty, TyKind};
use thiserror::Error;

use crate::{
    heap::storage::native::NativePayload,
    native::{
        managed::{NativeIdentity, native_type},
        payload::NativeData,
        shared::collections::ViewStorage,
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

/// Only named payloads have one installation-wide reverse lookup. A view is
/// selected by its declaring module and never qualifies as a detached DTO leaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::native) enum Carrier {
    Native(TypeId),
    Snapshot(TypeId),
    View(TypeId),
}

impl Carrier {
    pub(in crate::native) fn of<T: StorageType>() -> Self {
        if T::SNAPSHOT {
            Self::Snapshot(TypeId::of::<T>())
        } else {
            Self::Native(TypeId::of::<T>())
        }
    }

    pub(in crate::native) fn rust_type(self) -> TypeId {
        match self {
            Self::Native(id) | Self::Snapshot(id) | Self::View(id) => id,
        }
    }
}

#[derive(Debug)]
struct Registration {
    definition: TypeDef,
    carrier: Carrier,
    tag: u16,
    fixed_field: Option<Ty>,
}

/// Images share the installation's exact registrations, so a declaration can
/// disappear and return across reloads without changing its payload tag.
#[derive(Debug, Default)]
pub(crate) struct ManagedStorage {
    payloads: HashMap<DefinitionId, Arc<Registration>>,
    // Root and allocation requests have only a Rust carrier. Keep the
    // reverse map scoped to the same declarations as this image's tags.
    payload_types: HashMap<TypeId, Ty>,
    // Only installation needs this uniqueness check. Linked view operations
    // already carry their exact nominal type and look up the tag directly.
    views: HashSet<(ModuleIdentity, TypeId)>,
    // Buffer<T> uses typed GC arrays, not a Rust payload or a tag per T.
    buffer: Option<Arc<TypeDef>>,
    // Linked enum applications only. Include the managed fallback so a
    // successor cannot silently change an existing element stride.
    pub(crate) buffer_enums: HashMap<Ty, Option<PackedEnum>>,
}

impl ManagedStorage {
    pub(crate) fn is_empty(&self) -> bool {
        self.payloads.is_empty() && self.buffer.is_none()
    }

    pub(crate) fn is_snapshot(&self, id: &DefinitionId) -> bool {
        self.payloads
            .get(id)
            .is_some_and(|entry| matches!(entry.carrier, Carrier::Snapshot(_)))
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
            .is_some_and(|entry| entry.carrier.rust_type() == usage.rust_type)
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
            if let Carrier::Native(key) | Carrier::Snapshot(key) = registration.carrier {
                self.payload_types
                    .insert(key, installed.payload_types[&key].clone());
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
        if registration.carrier.rust_type() != TypeId::of::<T>() {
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
        self.bind_payload(
            declaration,
            Carrier::of::<T>(),
            T::fixed_field_type(),
            native_type::<T>,
        )
    }

    pub(crate) fn bind_view(
        &mut self,
        declaration: &TypeDeclaration,
        view: ViewStorage,
    ) -> Result<(), NativeStorageFault> {
        self.bind_payload(declaration, Carrier::View(view.carrier()), None, |id| {
            view.ty(id)
        })
    }

    fn bind_payload(
        &mut self,
        declaration: &TypeDeclaration,
        carrier: Carrier,
        fixed_field: Option<Ty>,
        resolve: impl FnOnce(&DefinitionId) -> Option<Ty>,
    ) -> Result<(), NativeStorageFault> {
        if !valid_storage(declaration, &CancellationToken::default()) {
            return Err(NativeStorageFault::InvalidContract);
        }
        let id = &declaration.declaration;
        let ty = resolve(id).ok_or(NativeStorageFault::Mismatch)?;
        let payloads = &mut self.storage.payloads;
        if payloads.contains_key(id) {
            return Err(NativeStorageFault::Duplicate);
        }
        let tag = u16::try_from(payloads.len()).map_err(|_| NativeStorageFault::TagLimit)?;
        match carrier {
            Carrier::View(key) => {
                if !self.storage.views.insert((id.module().clone(), key)) {
                    return Err(NativeStorageFault::Duplicate);
                }
            }
            Carrier::Native(key) | Carrier::Snapshot(key) => {
                let Entry::Vacant(slot) = self.storage.payload_types.entry(key) else {
                    return Err(NativeStorageFault::Duplicate);
                };
                slot.insert(ty);
            }
        }
        payloads.insert(
            id.clone(),
            Arc::new(Registration {
                definition: declaration.definition.clone(),
                carrier,
                tag,
                fixed_field,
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

#[cfg(test)]
mod tests {
    use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_exec::declarations::{
        TypeDeclaration, TypeDef, TypeDefKind, native::NativeStorageLayout,
    };

    use crate::{
        api::engine::registration::InstallError,
        native::{
            binding::NativeBindings,
            provider::ProviderIndex,
            shared::collections::{SharedList, ViewStorage},
        },
    };

    use super::{ManagedStorage, NativeStorageFault};

    fn declaration(module: &str, name: &str) -> TypeDeclaration {
        let root = DefinitionId::root(ModuleIdentity::single_file(module)).unwrap();
        TypeDeclaration {
            declaration: root.child(DefinitionKind::NativeType, name, 0).unwrap(),
            definition: TypeDef {
                name: name.into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: Vec::new(),
                bounds: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
            },
        }
    }

    #[test]
    fn identical_view_carriers_keep_module_local_types_and_tags_after_linking() {
        let view = ViewStorage::of::<SharedList<i32>>();
        let left = declaration("left", "SharedList0");
        let right = declaration("right", "SharedList0");
        let alias = declaration("left", "SharedList1");
        let mut providers = ProviderIndex::default();
        let mut bindings = NativeBindings::default();
        let mut linked = ManagedStorage::default();
        for record in [&left, &right] {
            let id = &record.declaration;
            view.index(&mut providers, id).unwrap();
            bindings.bind_view(record, view).unwrap();
            linked
                .link_type(bindings.storage(), id.clone(), &record.definition)
                .unwrap();
            assert!(!providers.is_snapshot(id));
            assert!(!linked.is_snapshot(id));
        }
        assert!(matches!(
            view.index(&mut providers, &alias.declaration),
            Err(InstallError::NativeStorage {
                source: NativeStorageFault::Mismatch,
                ..
            })
        ));
        assert_eq!(
            bindings.bind_view(&alias, view),
            Err(NativeStorageFault::Duplicate)
        );
        let [a, b] = [&left, &right].map(|record| {
            let ty = providers
                .view::<SharedList<i32>>(record.declaration.module())
                .unwrap();
            assert_eq!(
                linked.tag::<SharedList<u32>>(&ty),
                Err(NativeStorageFault::Mismatch)
            );
            linked.tag::<SharedList<i32>>(&ty).unwrap()
        });
        assert_ne!(a, b);
        assert!(linked.payload_type::<SharedList<i32>>().is_none());
    }
}
