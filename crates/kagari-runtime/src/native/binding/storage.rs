//! Installation registrations and lineage-local identities for managed Native payloads.

use std::{
    any::TypeId,
    collections::{HashMap, HashSet, hash_map::Entry},
    sync::Arc,
};

use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind, native::NativeStorageLayout,
        verify::type_definition_valid,
    },
    decode_limits::MAX_TABLE_RECORDS,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use thiserror::Error;

use crate::{
    heap::storage::native::{
        NativePayload,
        lanes::{LaneKind, LaneLayout},
    },
    native::payload::NativeData,
};

use super::{NativeBindings, ReferenceType};

/// One lane in an open-generic Native storage registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenericLane {
    /// Use the exact type of this zero-based declaration parameter.
    TypeParam(usize),
    /// Use this declaration parameter in a logical ring, not a prefix lane.
    RingTypeParam(usize),
    /// Use a fixed scalar type, including `Unit` but not `Never` or `String`.
    Scalar(BuiltinType),
    /// A traced edge to an immutable script String.
    String,
}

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

    #[error(
        "generic Native storage requires a nonempty lane schema with valid parameter indices and scalar types"
    )]
    InvalidLaneSchema,

    #[error("generic Native lanes cannot hold Never or direct or tuple-wrapped Host handles")]
    UnsupportedLaneType,

    #[error("generic Native storage requires concrete types with stable nominal identities")]
    UnsupportedApplication,

    #[error("image-local Native type token capacity exhausted")]
    TypeTokenLimit,

    #[error("generic Native storage linking cancelled")]
    Cancelled,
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
    ClosedGeneric(HashMap<Ty, Registration>),
    OpenGeneric {
        payload: TypeId,
        lanes: &'static [GenericLane],
    },
}

/// Lane credentials prepared from an authenticated declaration and a checked application.
#[derive(Debug)]
pub(crate) struct PreparedStorage {
    pub(crate) tag: u16,
    pub(crate) payload: TypeId,
    pub(crate) lanes: Box<[Ty]>,
    pub(crate) layouts: Box<[LaneLayout]>,
    pub(crate) tokens: Box<[u32]>,
}

#[derive(Debug)]
struct Descriptor {
    kind: LaneKind,
    storage: Option<Box<PreparedStorage>>,
}

/// The image shares only authenticated registrations with the installation.
/// Prepared entries are image-local; lineage tags survive unused generations.
#[derive(Debug, Default)]
pub(crate) struct ManagedStorage {
    declarations: HashMap<DefinitionId, Arc<RegisteredDeclaration>>,
    descriptors: Vec<Descriptor>,
    builtins: [Option<u32>; BuiltinType::Char as usize + 1],
    type_tokens: HashMap<Ty, u32>,
    lineage_tags: HashMap<Ty, u16>,
    next_tag: usize,
}

impl ManagedStorage {
    pub(crate) fn stage(
        installed: Option<&Self>,
        previous: Option<&Self>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let closed_limit = installed.map_or(0, |installed| installed.next_tag);
        let mut staged = Self {
            next_tag: closed_limit,
            ..Self::default()
        };
        if let Some(previous) = previous {
            // Successors use the same immutable installation; closed tags were
            // reserved even for declarations absent in the previous image.
            staged.next_tag = previous.next_tag.max(closed_limit);
            staged.lineage_tags.reserve(previous.lineage_tags.len());
            for (ty, &tag) in &previous.lineage_tags {
                cancel.check()?;
                staged.lineage_tags.insert(ty.clone(), tag);
            }
        }
        Ok(staged)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.declarations.is_empty()
    }

    pub(crate) fn has_open_generics(&self) -> bool {
        self.declarations
            .values()
            .any(|declaration| matches!(declaration.applications, Applications::OpenGeneric { .. }))
    }

    pub(crate) fn contains(&self, id: &DefinitionId) -> bool {
        self.declarations.contains_key(id)
    }

    pub(super) fn admits(&self, usage: &StorageUse) -> bool {
        self.application(&usage.ty)
            .is_some_and(|entry| entry.rust_type == usage.rust_type)
    }

    /// Exact adapters already checked the Rust identities during admission.
    /// Keep the source ordinal even when scalars and references are interleaved.
    pub(crate) fn payload_tags(&self, params: &[Ty]) -> Box<[Option<u16>]> {
        if !params
            .iter()
            .any(|ty| matches!(ty.kind(), TyKind::NativeObject(_)))
        {
            return Box::default();
        }
        params
            .iter()
            .map(|ty| self.application(ty).map(|entry| entry.tag))
            .collect()
    }

    pub(crate) fn link_type(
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

    pub(crate) fn generic(&self, ty: &Ty) -> Option<&PreparedStorage> {
        self.storage_for(self.type_token(ty)?)
    }

    pub(crate) fn storage_for(&self, token: u32) -> Option<&PreparedStorage> {
        self.descriptors.get(token as usize)?.storage.as_deref()
    }

    pub(crate) fn kind(&self, token: u32) -> Option<LaneKind> {
        self.descriptors
            .get(token as usize)
            .map(|descriptor| descriptor.kind)
    }

    pub(crate) fn builtin_token(&self, builtin: BuiltinType) -> Option<u32> {
        self.builtins[builtin as usize]
    }

    #[cfg(test)]
    pub(crate) fn install_test_storage<T: NativeData>(
        &mut self,
        tag: u16,
        lanes: Box<[Ty]>,
        layouts: Box<[LaneLayout]>,
    ) {
        assert!(self.descriptors.is_empty());
        assert_eq!(lanes.len(), layouts.len());
        // Test calls reserve token zero for their synthetic owner. Its fields
        // use the same exact type identities and builtin index as linked calls.
        self.descriptors.push(Descriptor {
            kind: LaneKind::Ref,
            storage: None,
        });
        let tokens = lanes
            .iter()
            .map(|ty| {
                let kind = lane_kind(ty, &CancellationToken::default()).unwrap();
                self.intern_type(ty, kind).unwrap()
            })
            .collect();
        self.descriptors[0].storage = Some(Box::new(PreparedStorage {
            tag,
            payload: TypeId::of::<T>(),
            lanes,
            layouts,
            tokens,
        }));
    }

    /// Return the credential for an interned exact type in this image only.
    pub(crate) fn type_token(&self, ty: &Ty) -> Option<u32> {
        self.type_tokens.get(ty).copied()
    }

    /// Intern the concrete carriers of a signature or an admitted layout.
    /// Tokens describe types only. The scoped call separately grants access.
    pub(crate) fn prepare_carriers<'a>(
        &mut self,
        pending: &mut Vec<&'a Ty>,
        seen: &mut HashSet<&'a Ty>,
        cancel: &CancellationToken,
    ) -> Result<(), NativeStorageFault> {
        while let Some(ty) = pending.pop() {
            cancel.check().map_err(|_| NativeStorageFault::Cancelled)?;
            if !seen.insert(ty) {
                continue;
            }
            self.prepare_type_token(ty, cancel)?;
            match ty.kind() {
                TyKind::NativeObject(nominal)
                | TyKind::Struct(nominal)
                | TyKind::Enum(nominal)
                | TyKind::Trait(nominal) => {
                    if let TyKind::NativeObject(_) = ty.kind() {
                        self.prepare_generic(ty, cancel)?;
                    }
                    // Includes Option payloads and the associated bindings of interfaces.
                    pending.extend(&nominal.arguments);
                    pending.extend(nominal.associated_types.values());
                }
                TyKind::Tuple(items) => pending.extend(items),
                TyKind::Array(item) | TyKind::Range(item, _) => pending.push(item),
                TyKind::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                // Carrier types have already been checked to be concrete.
                TyKind::Builtin(_)
                | TyKind::Host(_)
                | TyKind::Projection { .. }
                | TyKind::SelfType(_)
                | TyKind::Parameter(_)
                | TyKind::Infer(_)
                | TyKind::Unknown
                | TyKind::Error => {}
            }
        }
        Ok(())
    }

    pub(crate) fn prepare_type_token(
        &mut self,
        ty: &Ty,
        cancel: &CancellationToken,
    ) -> Result<(), NativeStorageFault> {
        if !ty.is_concrete() || self.type_token(ty).is_some() {
            return Ok(());
        }
        // Unsupported carriers may still occur in unrelated checked imports.
        // Their presence must not prevent linking other adapters.
        match lane_kind(ty, cancel) {
            Ok(kind) => self.intern_type(ty, kind).map(|_| ()),
            Err(NativeStorageFault::UnsupportedLaneType) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn intern_type(&mut self, ty: &Ty, kind: LaneKind) -> Result<u32, NativeStorageFault> {
        let next = self.descriptors.len();
        match self.type_tokens.entry(ty.clone()) {
            Entry::Occupied(entry) => Ok(*entry.get()),
            Entry::Vacant(entry) if next < MAX_TABLE_RECORDS => {
                let token = next as u32;
                self.descriptors.push(Descriptor {
                    kind,
                    storage: None,
                });
                if let TyKind::Builtin(builtin) = ty.kind() {
                    self.builtins[*builtin as usize] = Some(token);
                }
                entry.insert(token);
                Ok(token)
            }
            Entry::Vacant(_) => Err(NativeStorageFault::TypeTokenLimit),
        }
    }

    pub(crate) fn prepare_generic(
        &mut self,
        ty: &Ty,
        cancel: &CancellationToken,
    ) -> Result<(), NativeStorageFault> {
        let TyKind::NativeObject(nominal) = ty.kind() else {
            return Ok(());
        };
        let Some(declaration) = self.declarations.get(&nominal.declaration) else {
            return Ok(());
        };
        let Applications::OpenGeneric { payload, lanes } = declaration.applications else {
            return Ok(());
        };
        if self.generic(ty).is_some() {
            return Ok(());
        }
        if nominal.arguments.len() != declaration.definition.generic_params.len()
            || !nominal.associated_types.is_empty()
            || !ty.is_concrete()
        {
            return Err(NativeStorageFault::UnsupportedApplication);
        }
        // Concrete executable types name top-level nominals and trait-owned
        // associated types. Reject impl-owned IDs rather than retaining a
        // pair-specific normalization (or an unstable authored occurrence).
        ty.visit_definition_ids(&mut stable_identity, cancel)
            .map_err(|error| match error {
                DefinitionReferenceError::Cancelled => NativeStorageFault::Cancelled,
                _ => NativeStorageFault::UnsupportedApplication,
            })?;
        let mut types = Vec::with_capacity(lanes.len());
        let mut layouts = Vec::with_capacity(lanes.len());
        let mut tokens = Vec::with_capacity(lanes.len());
        for lane in lanes {
            cancel.check().map_err(|_| NativeStorageFault::Cancelled)?;
            let element = match *lane {
                GenericLane::TypeParam(index) | GenericLane::RingTypeParam(index) => {
                    nominal.arguments[index].clone()
                }
                GenericLane::Scalar(builtin) => Ty::builtin(builtin),
                GenericLane::String => Ty::builtin(BuiltinType::String),
            };
            let kind = lane_kind(&element, cancel)?;
            layouts.push(match lane {
                GenericLane::RingTypeParam(_) => LaneLayout::Ring(kind),
                _ => LaneLayout::Prefix(kind),
            });
            tokens.push(self.intern_type(&element, kind)?);
            types.push(element);
        }
        let token = self.intern_type(ty, LaneKind::Ref)?;
        let tag = match self.lineage_tags.entry(ty.clone()) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let tag = u16::try_from(self.next_tag).map_err(|_| NativeStorageFault::TagLimit)?;
                entry.insert(tag);
                self.next_tag += 1;
                tag
            }
        };
        self.descriptors[token as usize].storage = Some(Box::new(PreparedStorage {
            tag,
            payload,
            lanes: types.into_boxed_slice(),
            layouts: layouts.into_boxed_slice(),
            tokens: tokens.into_boxed_slice(),
        }));
        Ok(())
    }

    pub(crate) fn tag<T: NativePayload>(&self, ty: &Ty) -> Result<u16, NativeStorageFault> {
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
            Applications::ClosedGeneric(applications) => applications.get(ty),
            Applications::OpenGeneric { .. } => None,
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
                let Applications::ClosedGeneric(applications) = &mut owner.applications else {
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
                    Applications::ClosedGeneric([(ty, registration)].into())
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
    /// Register one payload metadata type and lane schema for an opaque
    /// declaration. Concrete lane types and tags are selected during linking.
    /// Returns a fault for invalid declarations, schemas or duplicate bindings.
    pub fn bind_generic_storage<T: NativeData>(
        &mut self,
        declaration: &TypeDeclaration,
        lanes: &'static [GenericLane],
    ) -> Result<(), NativeStorageFault> {
        let arity = declaration.definition.generic_params.len();
        if !valid_storage(declaration, &CancellationToken::default()) {
            return Err(NativeStorageFault::InvalidContract);
        }
        if lanes.is_empty()
            || lanes.iter().any(|lane| match *lane {
                GenericLane::TypeParam(index) | GenericLane::RingTypeParam(index) => index >= arity,
                GenericLane::Scalar(builtin) => scalar_kind(builtin).is_none(),
                GenericLane::String => false,
            })
        {
            return Err(NativeStorageFault::InvalidLaneSchema);
        }
        match self
            .storage
            .declarations
            .entry(declaration.declaration.clone())
        {
            Entry::Occupied(owner) if owner.get().definition != declaration.definition => {
                Err(NativeStorageFault::Mismatch)
            }
            Entry::Occupied(_) => Err(NativeStorageFault::Duplicate),
            Entry::Vacant(owner) => {
                owner.insert(Arc::new(RegisteredDeclaration {
                    definition: declaration.definition.clone(),
                    applications: Applications::OpenGeneric {
                        payload: TypeId::of::<T>(),
                        lanes,
                    },
                }));
                Ok(())
            }
        }
    }

    pub(crate) fn bind_storage<T: NativePayload + ReferenceType>(
        &mut self,
        declaration: &TypeDeclaration,
    ) -> Result<(), NativeStorageFault> {
        self.storage.install::<T>(declaration)
    }

    pub(crate) fn storage(&self) -> &ManagedStorage {
        &self.storage
    }
}

fn stable_identity(id: &DefinitionId) -> Result<(), DefinitionReferenceError> {
    let mut owner = id;
    while let Some(parent) = owner.parent().filter(|parent| !parent.is_root()) {
        owner = parent;
    }
    if owner.kind() == Some(DefinitionKind::Impl) {
        return Err(DefinitionReferenceError::InvalidContract);
    }
    Ok(())
}

#[inline]
pub(crate) fn scalar_kind(builtin: BuiltinType) -> Option<LaneKind> {
    Some(match builtin {
        BuiltinType::Unit => LaneKind::Unit,
        BuiltinType::Bool => LaneKind::Bool,
        BuiltinType::Char => LaneKind::Char,
        BuiltinType::I8 => LaneKind::I8,
        BuiltinType::I16 => LaneKind::I16,
        BuiltinType::I32 => LaneKind::I32,
        BuiltinType::I64 => LaneKind::I64,
        BuiltinType::U8 => LaneKind::U8,
        BuiltinType::U16 => LaneKind::U16,
        BuiltinType::U32 => LaneKind::U32,
        BuiltinType::U64 => LaneKind::U64,
        BuiltinType::F32 => LaneKind::F32,
        BuiltinType::F64 => LaneKind::F64,
        BuiltinType::Never | BuiltinType::String => return None,
    })
}

fn lane_kind(ty: &Ty, cancel: &CancellationToken) -> Result<LaneKind, NativeStorageFault> {
    match ty.kind() {
        TyKind::Builtin(BuiltinType::String) => Ok(LaneKind::Ref),
        TyKind::Builtin(builtin) => {
            scalar_kind(*builtin).ok_or(NativeStorageFault::UnsupportedLaneType)
        }
        TyKind::Host(_) => Err(NativeStorageFault::UnsupportedLaneType),
        TyKind::Tuple(items) => {
            // Match the value-level Host storage rule. Other reference owners
            // may still hide scoped capabilities; ingress must check parkability.
            let mut pending: Vec<_> = items.iter().collect();
            while let Some(value) = pending.pop() {
                cancel.check().map_err(|_| NativeStorageFault::Cancelled)?;
                match value.kind() {
                    TyKind::Host(_) => return Err(NativeStorageFault::UnsupportedLaneType),
                    TyKind::Tuple(items) => pending.extend(items),
                    _ => {}
                }
            }
            Ok(LaneKind::Ref)
        }
        _ => Ok(LaneKind::Ref),
    }
}

pub(crate) fn valid_storage(declaration: &TypeDeclaration, cancel: &CancellationToken) -> bool {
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

#[cfg(test)]
mod tests {
    use kagari_base::identity::ModuleIdentity;
    use kagari_types::ty::{GenericParam, NominalTy};

    use super::{
        BuiltinType, CancellationToken, DefinitionId, DefinitionKind, GenericLane, ManagedStorage,
        NativeBindings, NativeStorageFault, NativeStorageLayout, Ty, TypeDeclaration, TypeDef,
        TypeDefKind,
    };

    #[test]
    fn last_tag_can_be_reused_but_the_allocator_never_wraps() {
        let cancel = CancellationToken::default();
        let id = DefinitionId::root(ModuleIdentity::root("storage-limit"))
            .unwrap()
            .child(DefinitionKind::NativeType, "Buffer", 0)
            .unwrap();
        let contract = TypeDeclaration {
            declaration: id.clone(),
            definition: TypeDef {
                name: "Buffer".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![GenericParam {
                    owner: id.clone().into(),
                    position: 0,
                }],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        };
        let application = |builtin| {
            Ty::native_object(NominalTy {
                declaration: id.clone(),
                arguments: vec![Ty::builtin(builtin)],
                associated_types: Default::default(),
            })
        };
        let mut bindings = NativeBindings::default();
        bindings.storage.next_tag = usize::from(u16::MAX);
        bindings
            .bind_generic_storage::<()>(&contract, &[GenericLane::TypeParam(0)])
            .unwrap();
        let installed = bindings.storage();
        let stage = |previous| {
            let mut image = ManagedStorage::stage(Some(installed), previous, &cancel).unwrap();
            image
                .link_type(installed, id.clone(), &contract.definition)
                .unwrap();
            image
        };
        let mut a = stage(None);
        let last = application(BuiltinType::I32);
        a.prepare_generic(&last, &cancel).unwrap();
        assert_eq!(a.generic(&last).unwrap().tag, u16::MAX);

        let mut b = stage(Some(&a));
        let overflow = application(BuiltinType::U64);
        assert_eq!(
            b.prepare_generic(&overflow, &cancel),
            Err(NativeStorageFault::TagLimit)
        );
        assert!(b.generic(&overflow).is_none());
        b.prepare_generic(&last, &cancel).unwrap();
        assert_eq!(b.generic(&last).unwrap().tag, u16::MAX);
    }
}
