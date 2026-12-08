use std::{
    any::{Any, TypeId},
    collections::{HashMap, HashSet, hash_map::Entry},
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use kagari_base::identity::DefinitionKind;
use kagari_exec::declarations::{
    FieldDef, TypeDeclaration, TypeDefKind,
    host::{HostFieldRef, HostTypeOwnership},
};
use kagari_types::ty::Ty;

use crate::host::HostError;

use super::{
    BoundHostField, Commit, ErasedPrepare, HostBindings, HostFault, HostFieldBinding, HostSchema,
    Payload,
    scalar::{self, HostScalar},
};

impl Default for HostBindings {
    fn default() -> Self {
        Self {
            registry: new_authority(),
            schemas: HashMap::new(),
            fields: HashMap::new(),
        }
    }
}

impl HostBindings {
    /// Install the Rust type for an exact, already checked Host declaration.
    /// One declaration has one schema and Rust payload type in this installation.
    pub(in crate::kernel) fn install_type<T: Any + Send>(
        &mut self,
        declaration: TypeDeclaration,
    ) -> Result<Arc<HostSchema>, HostFault> {
        let id = &declaration.declaration;
        let definition = &declaration.definition;
        if id.depth() != 1
            || id.kind() != Some(DefinitionKind::HostType)
            || id.occurrence() != Some(0)
            || id.name() != Some(definition.name.as_str())
            || definition.name.is_empty()
            || !matches!(definition.kind, TypeDefKind::Host(policy) if policy.ownership == HostTypeOwnership::HostRoot)
            || !definition.generic_params.is_empty()
            || !definition.bounds.is_empty()
            || !definition.variants.is_empty()
        {
            return Err(HostFault::InvalidSchema);
        }
        let mut names = HashSet::new();
        if definition.fields.iter().any(|field| {
            field.name.is_empty()
                || field.host_policy.is_none()
                || !names.insert(field.name.as_str())
        }) {
            return Err(HostFault::InvalidSchema);
        }
        match self.schemas.entry(id.clone()) {
            Entry::Occupied(_) => Err(HostFault::DuplicateSchema),
            Entry::Vacant(entry) => Ok(Arc::clone(entry.insert(Arc::new(HostSchema {
                registry: self.registry,
                ty: Ty::host(id.clone()),
                declaration,
                rust_type: TypeId::of::<T>(),
            })))),
        }
    }

    /// Resolve a verified schema, including fieldless Host types used at ingress.
    pub(in crate::kernel) fn schema(
        &self,
        verified: &TypeDeclaration,
    ) -> Result<&Arc<HostSchema>, HostFault> {
        let schema = self
            .schemas
            .get(&verified.declaration)
            .ok_or(HostFault::MissingSchema)?;
        if &schema.declaration != verified {
            return Err(HostFault::SchemaMismatch);
        }
        Ok(schema)
    }

    /// Bind one declared readable field. The Rust adapter type must map to the
    /// exact Kagari Ty, with a prepare callback if and only if the field is `var`.
    pub(in crate::kernel) fn bind_field<T: Any + Send, V: HostScalar>(
        &mut self,
        id: &HostFieldRef,
        binding: HostFieldBinding<T, V>,
    ) -> Result<(), HostFault> {
        let schema = self
            .schemas
            .get(id.owner())
            .ok_or(HostFault::MissingSchema)?;
        let field = scalar_field(id, &schema.declaration)?;
        if TypeId::of::<T>() != schema.rust_type {
            return Err(HostFault::WrongRustType);
        }
        if Ty::builtin(V::TYPE) != field.ty || field.mutable != binding.prepare.is_some() {
            return Err(HostFault::FieldBindingMismatch);
        }
        match self.fields.entry(id.field().clone()) {
            Entry::Occupied(_) => Err(HostFault::DuplicateFieldBinding),
            Entry::Vacant(entry) => {
                entry.insert(Arc::new(binding.erase(Arc::clone(schema), field.clone())));
                Ok(())
            }
        }
    }

    /// Link a verified use without executing Rust code. Visibility of the use
    /// was checked by the verifier; equality preserves the same field policy.
    pub(in crate::kernel) fn link_field(
        &self,
        id: &HostFieldRef,
        verified_owner: &TypeDeclaration,
    ) -> Result<Arc<BoundHostField>, HostFault> {
        let schema = self.schema(verified_owner)?;
        let field = scalar_field(id, verified_owner)?;
        let binding = self
            .fields
            .get(id.field())
            .ok_or(HostFault::MissingFieldBinding)?;
        if !Arc::ptr_eq(&binding.schema, schema) || &binding.field != field {
            return Err(HostFault::FieldBindingMismatch);
        }
        Ok(Arc::clone(binding))
    }
}

impl HostSchema {
    pub(in crate::kernel) fn ty(&self) -> &Ty {
        &self.ty
    }
}

impl BoundHostField {
    pub(in crate::kernel) fn ty(&self) -> &Ty {
        &self.field.ty
    }
}

impl<T: Any + Send, V: HostScalar> HostFieldBinding<T, V> {
    pub(in crate::kernel) fn new(
        get: impl Fn(&T) -> Result<V, HostError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            get: Box::new(get),
            prepare: None,
        }
    }

    /// Prepare with shared access and commit with unique access. The owned
    /// commit action cannot borrow the preparation arguments. Preparation must
    /// not change the target (including via interior mutability); commit only
    /// publishes the prepared change and must not reenter or fail.
    pub(in crate::kernel) fn with_setter<C>(
        mut self,
        prepare: impl Fn(&T, V) -> Result<C, HostError> + Send + Sync + 'static,
    ) -> Self
    where
        C: FnOnce(&mut T) + 'static,
    {
        self.prepare = Some(Box::new(move |value, next| {
            Ok(Box::new(prepare(value, next)?))
        }));
        self
    }

    fn erase(self, schema: Arc<HostSchema>, field: FieldDef) -> BoundHostField {
        let Self { get, prepare } = self;
        BoundHostField {
            schema,
            field,
            get: Box::new(move |value| {
                let value = value.downcast_ref::<T>().ok_or(HostFault::WrongRustType)?;
                Ok(get(value)?.encode())
            }),
            prepare: prepare.map(|prepare| {
                Box::new(move |value: &Payload, bits| {
                    let next = V::decode(bits).ok_or(HostFault::InvalidScalar)?;
                    let value = value.downcast_ref::<T>().ok_or(HostFault::WrongRustType)?;
                    let commit = prepare(value, next)?;
                    Ok(Box::new(move |value: &mut Payload| {
                        // The same reserved payload is passed to preparation and commit.
                        commit(
                            value
                                .downcast_mut::<T>()
                                .expect("prepared Host payload type"),
                        );
                    }) as Commit<Payload>)
                }) as Box<ErasedPrepare>
            }),
        }
    }
}

fn scalar_field<'a>(
    id: &HostFieldRef,
    owner: &'a TypeDeclaration,
) -> Result<&'a FieldDef, HostFault> {
    let field = id.resolve(owner).map_err(|_| HostFault::InvalidField)?;
    if !field.host_policy.is_some_and(|policy| policy.readable) {
        return Err(HostFault::InvalidField);
    }
    if !scalar::supported(&field.ty) {
        return Err(HostFault::UnsupportedFieldType);
    }
    Ok(field)
}

pub(super) fn new_authority() -> NonZeroU64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("compact Host authority exhausted");
    NonZeroU64::new(id).expect("Host authority allocator issued zero")
}
