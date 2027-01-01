//! Prepare a finite Rust record dependency graph before installing any contracts.

use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet},
    iter,
};

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::declarations::{FieldDef, TypeDef, TypeDefKind, collection::CollectionDemand};
use kagari_types::{
    declaration::VariantDef,
    language::binding,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

use crate::{
    api::{engine::registration::InstallError, value::NativeRoot},
    native::{
        binding::storage::StorageUse,
        managed::NativeIdentity,
        payload::NativeData,
        provider::ProviderIndex,
        shared::{Shared, SharedType},
    },
};

use super::{
    element::{Types, detached_shape},
    named::{NamedRecord, RecordSchema},
    types::Codec,
};

/// Select the checked codec used inside structural carriers. A derived record
/// selects itself so nested uses retain its installation-local declaration.
#[doc(hidden)]
pub trait RecordCarrier {
    type Route;
}

/// Rust's static record description, independent of an individual value.
pub trait RecordDefinition: 'static {
    /// Select direct field conversion or the optional Serde representation.
    type Codec;

    const NAME: &'static str;
    const KIND: RecordKind;
    /// Optional canonical script path for explicit authorization.
    const PATH: Option<&'static str> = None;

    fn record_shape(registration: &mut RecordRegistration<'_>)
    -> Result<RecordShape, InstallError>;
}

#[derive(Clone, Copy)]
pub enum RecordKind {
    Struct,
    ValueStruct,
    Enum,
}

impl RecordKind {
    pub(super) fn definition(self) -> TypeDefKind {
        match self {
            Self::Struct => TypeDefKind::Struct,
            Self::ValueStruct => TypeDefKind::ValueStruct,
            Self::Enum => TypeDefKind::Enum,
        }
    }

    pub(crate) fn identity(self) -> DefinitionKind {
        self.definition().definition_kind()
    }

    pub(crate) fn ty(self, declaration: DefinitionId) -> Ty {
        let nominal = NominalTy {
            declaration,
            arguments: Vec::new(),
            associated_types: Default::default(),
        };
        match self {
            Self::Struct => Ty::structure(nominal),
            Self::ValueStruct => Ty::value_struct(nominal),
            Self::Enum => Ty::enumeration(nominal),
        }
    }
}

/// The finite structural descriptions supported by the public derives.
pub enum RecordShape {
    Struct(Vec<(&'static str, Ty)>),
    ValueStruct(Vec<(&'static str, Ty)>),
    Enum(Vec<(&'static str, Vec<Ty>)>),
}

impl RecordShape {
    fn definition(self, name: &str) -> TypeDef {
        let mutable = matches!(self, Self::Struct(_));
        let (kind, fields, variants) = match self {
            Self::Struct(fields) | Self::ValueStruct(fields) => (
                if mutable {
                    TypeDefKind::Struct
                } else {
                    TypeDefKind::ValueStruct
                },
                fields
                    .into_iter()
                    .map(|(name, ty)| FieldDef {
                        host_policy: None,
                        visibility: Visibility::Public,
                        name: name.into(),
                        ty,
                        mutable,
                    })
                    .collect(),
                Vec::new(),
            ),
            Self::Enum(variants) => (
                TypeDefKind::Enum,
                Vec::new(),
                variants
                    .into_iter()
                    .map(|(name, payload)| VariantDef {
                        name: name.into(),
                        payload,
                        shape: Default::default(),
                    })
                    .collect(),
            ),
        };
        TypeDef {
            name: name.into(),
            kind,
            generic_params: Vec::new(),
            bounds: Vec::new(),
            fields,
            variants,
        }
    }
}

/// Stage typed dependencies relative to the selected module. Headers precede
/// recursive children, and an incomplete graph is discarded on error.
pub struct RecordRegistration<'a> {
    owner: &'a DefinitionId,
    providers: &'a ProviderIndex,
    drafts: BTreeMap<DefinitionId, Draft>,
    active: Vec<TypeId>,
    storage: Vec<StorageUse>,
}

struct Draft {
    data_type: TypeId,
    body: Option<TypeDef>,
    demands: Vec<CollectionDemand>,
}

pub(crate) struct DerivedSchemas {
    pub(crate) storage: Vec<StorageUse>,
    pub(crate) records: Vec<(DefinitionId, TypeId, TypeDef)>,
    pub(crate) demands: Vec<CollectionDemand>,
    pub(crate) detached: BTreeSet<DefinitionId>,
}

/// Reject every record that can reach an actor-local capability. Propagating
/// backwards from invalid leaves keeps independent recursive components valid
/// and avoids approving a cycle before all its outgoing edges have been seen.
fn detached_records(
    types: &Types<'_>,
    records: &[(DefinitionId, TypeId, TypeDef)],
    demands: &[CollectionDemand],
) -> BTreeSet<DefinitionId> {
    let adapters: BTreeMap<_, _> = demands
        .iter()
        .map(|d| ((&d.owner, d.field.as_str()), d))
        .collect();
    let mut detached: BTreeSet<_> = records.iter().map(|(id, _, _)| id.clone()).collect();
    let mut parents = BTreeMap::<_, Vec<_>>::new();
    let mut local = Vec::new();
    for (id, _, definition) in records {
        // The worker receives packed entries, not the script collection object.
        let fields = definition.fields.iter().map(|field| {
            adapters
                .get(&(id, field.name.as_str()))
                .filter(|d| d.collection == field.ty)
                .map_or(&field.ty, |d| &d.entries)
        });
        let payloads = definition
            .variants
            .iter()
            .flat_map(|variant| &variant.payload);
        if !fields.chain(payloads).all(|ty| {
            detached_shape(types, ty, |child| {
                if !detached.contains(child) {
                    return false;
                }
                parents.entry(child).or_default().push(id);
                true
            })
        }) {
            local.push(id);
        }
    }
    while let Some(id) = local.pop() {
        if detached.remove(id)
            && let Some(dependents) = parents.remove(id)
        {
            local.extend(dependents);
        }
    }
    detached
}

impl<'a> RecordRegistration<'a> {
    pub(crate) fn prepare<T: RecordDefinition>(
        target: &'a DefinitionId,
        providers: &'a ProviderIndex,
    ) -> Result<DerivedSchemas, InstallError> {
        let owner = target
            .parent()
            .ok_or_else(|| InstallError::RecordSchema(target.clone()))?;
        let mut registration = Self {
            owner,
            providers,
            drafts: BTreeMap::new(),
            active: Vec::new(),
            storage: Vec::new(),
        };
        if registration.target::<T>()? != *target {
            return Err(InstallError::RecordSchema(target.clone()));
        }
        registration.dependency::<T>()?;
        let mut records = Vec::with_capacity(registration.drafts.len());
        let mut demands = Vec::new();
        for (id, draft) in registration.drafts {
            let definition = draft
                .body
                .ok_or_else(|| InstallError::RecordSchema(id.clone()))?;
            records.push((id, draft.data_type, definition));
            demands.extend(draft.demands);
        }
        let types = Types::Preparing(providers, &mut Default::default());
        let detached = detached_records(&types, &records, &demands);
        Ok(DerivedSchemas {
            storage: registration.storage,
            records,
            demands,
            detached,
        })
    }

    /// Include the ordinary schema of a named owned field or payload.
    pub fn dependency<T: RecordDefinition>(&mut self) -> Result<Ty, InstallError> {
        let id = self.target::<T>()?;
        let data_type = TypeId::of::<T>();
        if let Some(previous) = self.drafts.get(&id) {
            if previous.data_type != data_type {
                return Err(InstallError::RecordSchema(id));
            }
            return Ok(T::KIND.ty(id));
        }
        if self.active.len() >= 64 || self.drafts.len() >= 4_096 {
            return Err(InstallError::RecordSchema(id));
        }
        self.drafts.insert(
            id.clone(),
            Draft {
                data_type,
                body: None,
                demands: Vec::new(),
            },
        );
        self.active.push(data_type);
        let body = T::record_shape(self);
        self.active.pop();
        let body = body?.definition(T::NAME);
        let draft = self.drafts.get_mut(&id).expect("staged record header");
        if T::KIND.definition() != body.kind
            || draft.demands.iter().any(|demand| {
                !body
                    .fields
                    .iter()
                    .any(|field| field.name == demand.field && field.ty == demand.collection)
            })
        {
            return Err(InstallError::RecordSchema(id));
        }
        draft.body = Some(body);
        Ok(T::KIND.ty(id))
    }

    /// Include the exact declared type produced by a Rust field carrier.
    pub fn field<T: RecordFieldType>(&mut self) -> Result<Ty, InstallError> {
        T::record_field_type(self)
    }

    fn payload<T: NativeIdentity>(&mut self) -> Result<Ty, InstallError> {
        self.providers
            .native::<T>(&mut self.storage)
            .ok_or_else(|| InstallError::RecordSchema(self.owner.clone()))
    }

    /// Select a registered script collection for a named field. Its Rust
    /// carrier supplies the packed entries for both conversion operations.
    pub fn collection<O: RecordDefinition, T: RecordFieldType>(
        &mut self,
        field: &'static str,
        path: &'static str,
    ) -> Result<Ty, InstallError> {
        let owner = self.target::<O>()?;
        if self.active.last() != Some(&TypeId::of::<O>()) {
            return Err(InstallError::RecordSchema(owner));
        }
        let target = self.providers.collection(path).cloned().ok_or_else(|| {
            InstallError::RecordCollection {
                owner: owner.clone(),
                field,
                path,
            }
        })?;
        let entries = self.field::<T>()?;
        let demand = CollectionDemand::new(owner.clone(), field, path, target, entries)
            .ok_or_else(|| InstallError::RecordCollection {
                owner: owner.clone(),
                field,
                path,
            })?;
        let draft = self.drafts.get_mut(&owner).expect("active record header");
        if draft.demands.iter().any(|prior| prior.field == field) {
            return Err(InstallError::RecordSchema(owner));
        }
        let ty = demand.collection.clone();
        draft.demands.push(demand);
        Ok(ty)
    }

    /// Describe a Serde field using the reviewed owned representation subset.
    #[cfg(feature = "serde")]
    pub fn serde_field<T: SerdeFieldType>(&mut self) -> Result<Ty, InstallError> {
        T::record_field_type(self)
    }

    fn target<T: RecordDefinition>(&self) -> Result<DefinitionId, InstallError> {
        if let Some(path) = T::PATH {
            let module = self.owner.module();
            let expected = iter::once(module.package().as_str())
                .chain(module.segments())
                .chain([T::NAME]);
            if !path.split("::").eq(expected) {
                return Err(InstallError::RecordSchema(self.owner.clone()));
            }
        }
        self.owner
            .child(T::KIND.identity(), T::NAME, 0)
            .map_err(|_| InstallError::RecordSchema(self.owner.clone()))
    }
}

/// Obtain a field's exact type and recursively stage any owned schemas.
pub trait RecordFieldType {
    fn record_field_type(registration: &mut RecordRegistration<'_>) -> Result<Ty, InstallError>;
}

/// The static subset with a Serde representation, independent of direction.
#[cfg(feature = "serde")]
pub trait SerdeFieldType: RecordFieldType {}

impl<S: RecordSchema, T: RecordDefinition> RecordFieldType for NamedRecord<S, T> {
    fn record_field_type(registration: &mut RecordRegistration<'_>) -> Result<Ty, InstallError> {
        let id = S::declaration();
        if id != registration.target::<T>()? {
            return Err(InstallError::RecordSchema(id));
        }
        registration.dependency::<T>()
    }
}

impl<T: NativeData + NativeIdentity> RecordFieldType for NativeRoot<T> {
    fn record_field_type(registration: &mut RecordRegistration<'_>) -> Result<Ty, InstallError> {
        registration.payload::<T>()
    }
}

impl<T: SharedType> RecordFieldType for Shared<T> {
    fn record_field_type(registration: &mut RecordRegistration<'_>) -> Result<Ty, InstallError> {
        registration.payload::<Self>()
    }
}

macro_rules! leaf {
    ($($ty:ty),+ $(,)?) => {$(
        impl RecordFieldType for $ty {
            fn record_field_type(_: &mut RecordRegistration<'_>) -> Result<Ty, InstallError> {
                Ok(<Self as Codec>::ty())
            }
        }

        #[cfg(feature = "serde")]
        impl SerdeFieldType for $ty {}
    )+};
}

leaf!(
    (),
    bool,
    char,
    i8,
    i16,
    i32,
    i64,
    isize,
    u8,
    u16,
    u32,
    u64,
    usize,
    f32,
    f64,
    String
);

impl<T: RecordFieldType> RecordFieldType for Box<T> {
    fn record_field_type(registration: &mut RecordRegistration<'_>) -> Result<Ty, InstallError> {
        registration.field::<T>()
    }
}

impl<T: RecordFieldType> RecordFieldType for Option<T> {
    fn record_field_type(registration: &mut RecordRegistration<'_>) -> Result<Ty, InstallError> {
        registration.field::<T>().map(binding::option)
    }
}

impl<T: RecordFieldType, E: RecordFieldType> RecordFieldType for Result<T, E> {
    fn record_field_type(registration: &mut RecordRegistration<'_>) -> Result<Ty, InstallError> {
        Ok(binding::result(
            registration.field::<T>()?,
            registration.field::<E>()?,
        ))
    }
}

#[cfg(feature = "serde")]
impl<T: SerdeFieldType> SerdeFieldType for Box<T> {}

#[cfg(feature = "serde")]
impl<T: SerdeFieldType> SerdeFieldType for Option<T> {}

#[cfg(feature = "serde")]
impl<T: SerdeFieldType, E: SerdeFieldType> SerdeFieldType for Result<T, E> {}

macro_rules! tuple {
    ($($ty:ident),+ $(,)?) => {
        impl<$($ty: RecordFieldType),+> RecordFieldType for ($($ty,)+) {
            fn record_field_type(registration: &mut RecordRegistration<'_>) -> Result<Ty, InstallError> {
                Ok(Ty::tuple(vec![$(registration.field::<$ty>()?),+]))
            }
        }

        #[cfg(feature = "serde")]
        impl<$($ty: SerdeFieldType),+> SerdeFieldType for ($($ty,)+) {}
    };
}

tuple!(A);
tuple!(A, B);
tuple!(A, B, C);
tuple!(A, B, C, D);
tuple!(A, B, C, D, E);
tuple!(A, B, C, D, E, F);
tuple!(A, B, C, D, E, F, G);
tuple!(A, B, C, D, E, F, G, H);
tuple!(A, B, C, D, E, F, G, H, I);
tuple!(A, B, C, D, E, F, G, H, I, J);
tuple!(A, B, C, D, E, F, G, H, I, J, K);
tuple!(A, B, C, D, E, F, G, H, I, J, K, L);

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_derive::{KagariValue, NativeType, SharedType};
    use kagari_exec::declarations::{
        TypeDeclaration, TypeDef, TypeDefKind, native::NativeStorageLayout,
    };

    use crate::{
        api::value::NativeRoot,
        native::{
            binding::NativeBindings,
            provider::{ProviderIndex, RecordContract},
            shared::Shared,
        },
        vm::conversion::{element::Types, schema::RecordSchemas},
    };

    #[derive(Clone, Copy, Debug, NativeType)]
    struct Payload;

    #[derive(SharedType)]
    struct Leaf {}

    #[derive(KagariValue)]
    struct Tree {
        leaf: Option<Shared<Leaf>>,
        #[kagari(as = "std::collections::HashMap")]
        children: BTreeMap<i32, Tree>,
    }

    #[derive(KagariValue)]
    struct Branch {
        tree: Tree,
        back: Option<Box<Cycle>>,
        #[kagari(as = "std::collections::HashMap")]
        roots: BTreeMap<i32, NativeRoot<Payload>>,
    }

    #[derive(KagariValue)]
    enum Cycle {
        Next(Branch),
    }

    #[test]
    fn detached_graph_propagates_local_capabilities_through_cycles() {
        let owner = DefinitionId::root(ModuleIdentity::single_file("record")).unwrap();
        let mut providers = ProviderIndex::default();
        providers.register_collection(
            "std::collections::HashMap",
            owner.child(DefinitionKind::Struct, "HashMap", 0).unwrap(),
        );
        let opaque = |name: &str| TypeDeclaration {
            declaration: owner.child(DefinitionKind::NativeType, name, 0).unwrap(),
            definition: TypeDef {
                name: name.into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: Vec::new(),
                bounds: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
            },
        };
        let native = opaque("Payload");
        let snapshot = opaque("Leaf");
        providers
            .insert_native::<Payload>(&native.declaration)
            .unwrap();
        providers
            .insert_native::<Shared<Leaf>>(&snapshot.declaration)
            .unwrap();
        let graph = RecordContract::prepare::<Branch>(&owner, &providers).unwrap();
        providers.insert(&graph).unwrap();
        let mut schemas = RecordSchemas::default();
        schemas
            .bind_graph(&graph.root, graph.carrier, graph.derived)
            .unwrap();
        let mut bindings = NativeBindings::default();
        bindings.bind_storage::<Payload>(&native).unwrap();
        bindings.bind_storage::<Shared<Leaf>>(&snapshot).unwrap();
        for mut types in [
            Types::Preparing(&providers, &mut Default::default()),
            Types::Linked(&schemas, bindings.storage()),
        ] {
            let snapshot = types.element::<Option<Shared<Leaf>>>().unwrap();
            assert!(types.detached(&snapshot));
            let payload = types.element::<NativeRoot<Payload>>().unwrap();
            assert!(!types.detached(&payload));
            let owned = types
                .element::<Result<Option<Vec<Tree>>, String>>()
                .unwrap();
            assert!(types.detached(&owned));
            assert!(
                !Types::Preparing(&ProviderIndex::default(), &mut Default::default())
                    .detached(&owned)
            );
            let branch = types.element::<Branch>().unwrap();
            assert!(!types.detached(&branch));
            let local = types.element::<Result<Tree, Cycle>>().unwrap();
            assert!(!types.detached(&local));
        }
    }
}
