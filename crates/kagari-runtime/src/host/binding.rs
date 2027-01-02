use std::{
    any::{Any, TypeId},
    collections::{HashMap, HashSet, hash_map::Entry},
    iter,
    marker::PhantomData,
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::program::contract::HostField as FieldRequest;
use kagari_exec::declarations::{
    FieldDef, TypeDeclaration, TypeDefKind,
    host::{HostFieldPolicy, HostFieldRef, HostTypeOwnership},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};

use crate::{
    api::runtime::dynamic::{ValType, Value},
    host::{Getter, HostError, HostField, Prepare},
    scalar::{self, Scalar},
};

use super::{
    BoundHostField, Commit, ErasedPrepare, FieldValue, HostBindings, HostFault, HostFieldBinding,
    HostHandle, HostRefKind, HostRefValue, HostSchema, HostType, Payload,
};

pub(crate) fn matches_sdk_declaration<T: HostType>(id: &DefinitionId) -> bool {
    let module = id.module();
    let path = iter::once(module.package().as_str())
        .chain(module.segments())
        .chain([T::NAME]);
    id.depth() == 1
        && id.kind() == Some(DefinitionKind::HostType)
        && id.name() == Some(T::NAME)
        && id.occurrence() == Some(0)
        && T::PATH.is_none_or(|target| target.split("::").eq(path))
}

impl Default for HostBindings {
    fn default() -> Self {
        Self {
            registry: new_authority(),
            schemas: HashMap::new(),
            sdk_schemas: HashMap::new(),
            fields: HashMap::new(),
        }
    }
}

impl HostBindings {
    /// Install the Rust type for an exact, already checked Host declaration.
    /// One declaration has one schema and Rust payload type in this installation.
    pub(crate) fn install_type<T: Any + Send>(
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

    /// Only SDK declarations have a unique reverse mapping. Low-level adapters
    /// may use the same Rust payload under any number of declarations.
    pub(crate) fn index_sdk_schema(&mut self, schema: &Arc<HostSchema>) -> Result<(), HostFault> {
        match self.sdk_schemas.entry(schema.rust_type) {
            Entry::Occupied(_) => Err(HostFault::DuplicateSchema),
            Entry::Vacant(entry) => {
                entry.insert(Arc::clone(schema));
                Ok(())
            }
        }
    }

    pub(crate) fn sdk_schema<T: HostType>(&self) -> Option<&Arc<HostSchema>> {
        self.sdk_schemas.get(&TypeId::of::<T>())
    }

    /// Enumerate only installed, readable public adapters in declaration order.
    #[cfg(feature = "debugger")]
    pub(crate) fn inspect_fields<'a>(
        &'a self,
        id: &DefinitionId,
    ) -> Result<impl Iterator<Item = (&'a str, &'a BoundHostField)> + 'a, HostFault> {
        let schema = self.schema_for_declaration(id)?;
        Ok(schema
            .declaration
            .definition
            .fields
            .iter()
            .filter_map(move |field| {
                if field.visibility != Visibility::Public {
                    return None;
                }
                let key = schema
                    .declaration
                    .declaration
                    .child(DefinitionKind::Field, &field.name, 0)
                    .ok()?;
                let adapter = self.fields.get(&key)?;
                Some((field.name.as_str(), adapter.as_ref()))
            }))
    }

    pub(crate) fn contains_type(&self, id: &DefinitionId) -> bool {
        self.schemas.contains_key(id)
    }

    pub(crate) fn contains_field(&self, id: &HostFieldRef) -> bool {
        self.fields.contains_key(id.field())
    }

    /// Resolve an installed schema for a linked Host signature.
    pub(crate) fn schema_for_declaration(
        &self,
        declaration: &DefinitionId,
    ) -> Result<&Arc<HostSchema>, HostFault> {
        self.schemas
            .get(declaration)
            .ok_or(HostFault::MissingSchema)
    }

    /// Bind one declared readable field. The Rust adapter type must map to the
    /// exact Kagari Ty, with a prepare callback if and only if the field is `var`.
    pub(crate) fn bind_field<T: Any + Send, V: FieldCarrier>(
        &mut self,
        id: &HostFieldRef,
        binding: HostFieldBinding<T, V>,
    ) -> Result<(), HostFault> {
        let schema = self
            .schemas
            .get(id.owner())
            .ok_or(HostFault::MissingSchema)?;
        let field = supported_field(id, &schema.declaration)?;
        if TypeId::of::<T>() != schema.rust_type {
            return Err(HostFault::WrongRustType);
        }
        if !V::matches(&field.ty) || field.mutable != binding.prepare.is_some() {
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

    /// Check a schema's installation and Rust payload without borrowing a store.
    pub(crate) fn check_schema<T: Any + Send>(&self, schema: &HostSchema) -> Result<(), HostFault> {
        schema.check_registration::<T>(self.registry)
    }

    pub(crate) fn check_payload(
        &self,
        declaration: &DefinitionId,
        expected: TypeId,
    ) -> Result<(), HostFault> {
        let schema = self
            .schemas
            .get(declaration)
            .ok_or(HostFault::MissingSchema)?;
        if schema.rust_type != expected {
            return Err(HostFault::WrongRustType);
        }
        Ok(())
    }

    pub(crate) fn check_sdk_payload(
        &self,
        declaration: &DefinitionId,
        expected: TypeId,
    ) -> Result<(), HostFault> {
        self.check_payload(declaration, expected)?;
        let schema = self
            .sdk_schemas
            .get(&expected)
            .ok_or(HostFault::MissingSchema)?;
        if schema.declaration.declaration != *declaration {
            return Err(HostFault::SchemaMismatch);
        }
        Ok(())
    }

    /// Resolve the file's field request against this installation alone.
    /// The instruction verifier separately enforces the subset of requested rights.
    pub(crate) fn link_field(
        &self,
        id: &HostFieldRef,
        caller: &ModuleIdentity,
        request: &FieldRequest,
    ) -> Result<Arc<BoundHostField>, HostFault> {
        let schema = self.schema_for_declaration(id.owner())?;
        let field = supported_field(id, &schema.declaration)?;
        if schema.ty() != &request.owner
            || request.binding.as_ref() != field.name
            || !field.visibility.allows(id.owner().module(), caller)
        {
            return Err(HostFault::InvalidField);
        }
        if field.ty != request.ty || (request.write && !field.mutable) {
            return Err(HostFault::FieldBindingMismatch);
        }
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
    pub(crate) fn ty(&self) -> &Ty {
        &self.ty
    }

    pub(super) fn check_registration<T: Any + Send>(
        &self,
        registry: NonZeroU64,
    ) -> Result<(), HostFault> {
        if self.registry != registry {
            return Err(HostFault::RegistryMismatch);
        }
        if self.rust_type != TypeId::of::<T>() {
            return Err(HostFault::WrongRustType);
        }
        Ok(())
    }
}

impl BoundHostField {
    pub(crate) fn ty(&self) -> &Ty {
        &self.field.ty
    }

    pub(crate) fn ref_kind(&self) -> Option<HostRefKind> {
        HostRefKind::for_type(self.ty())
    }
}

impl HostRefKind {
    fn for_type(ty: &Ty) -> Option<Self> {
        match ty.kind() {
            TyKind::Builtin(BuiltinType::String) => Some(Self::String),
            TyKind::Host(_) => Some(Self::Handle),
            _ => None,
        }
    }
}

#[allow(
    private_bounds,
    reason = "only built-in Host field carriers are supported"
)]
impl<T: Any + Send, V: FieldCarrier> HostFieldBinding<T, V> {
    /// Create the read half of an adapter for an exact registered field.
    pub fn new(get: impl Fn(&T) -> Result<V, HostError> + Send + Sync + 'static) -> Self {
        Self {
            get: Box::new(get),
            prepare: None,
        }
    }

    /// Prepare with shared access and commit with unique access. The owned
    /// commit action cannot borrow the preparation arguments. Preparation must
    /// not change the target (including via interior mutability); commit only
    /// publishes the prepared change and must not reenter or fail.
    pub fn with_setter<C>(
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
                Box::new(move |value: &Payload, next| {
                    let next = V::decode(next)?;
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

/// A descriptor-backed scalar or owned String field. Getters and preparation
/// borrow shared state; only an accepted commit receives exclusive access.
pub struct DynamicHostField<T> {
    name: String,
    ty: ValType,
    get: Box<Getter<T, Value>>,
    prepare: Option<Box<Prepare<T, Value>>>,
}

impl<T: Any + Send> DynamicHostField<T> {
    pub fn new(
        name: impl Into<String>,
        ty: ValType,
        get: impl Fn(&T) -> Result<Value, HostError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            ty,
            get: Box::new(get),
            prepare: None,
        }
    }

    /// Preparation may fail, but must not mutate the target. The resulting
    /// action must be infallible, non-reentrant and safe to drop uncommitted.
    pub fn with_setter<C: FnOnce(&mut T) + 'static>(
        mut self,
        prepare: impl Fn(&T, Value) -> Result<C, HostError> + Send + Sync + 'static,
    ) -> Self {
        self.prepare = Some(Box::new(move |value, next| {
            Ok(Box::new(prepare(value, next)?))
        }));
        self
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub fn definition(&self) -> Option<FieldDef> {
        if self.ty == ValType::Unit {
            return None;
        }
        Some(FieldDef {
            host_policy: Some(HostFieldPolicy { readable: true }),
            visibility: Visibility::Public,
            name: self.name.clone(),
            ty: self.ty.provider_type()?,
            mutable: self.prepare.is_some(),
        })
    }

    pub(crate) fn bind(
        self,
        bindings: &mut HostBindings,
        id: &HostFieldRef,
    ) -> Result<(), HostFault> {
        let Self {
            ty, get, prepare, ..
        } = self;
        // Dispatch once at installation. The typed adapter then validates the
        // exact schema and all incoming bits before invoking user preparation.
        macro_rules! bind {
            ($($tag:ident),+) => {
                match ty {
                    $(ValType::$tag => {
                        let mut binding = HostFieldBinding::new(move |owner| match get(owner)? {
                            Value::$tag(value) => Ok(value),
                            _ => Err(HostError::new("Host field result type mismatch")),
                        });
                        if let Some(prepare) = prepare {
                            binding = binding.with_setter(move |owner, value| prepare(owner, Value::$tag(value)));
                        }
                        bindings.bind_field(id, binding)
                    },)+
                    _ => Err(HostFault::UnsupportedFieldType),
                }
            };
        }
        bind!(
            I8, I16, I32, I64, U8, U16, U32, U64, F32, F64, Bool, Char, String
        )
    }
}

impl<T: Any + Send> HostField<T> {
    /// A field without an exact inferred type requires explicit registration.
    pub fn definition(&self) -> Option<&FieldDef> {
        self.definition.as_ref()
    }

    #[doc(hidden)]
    #[allow(
        private_bounds,
        reason = "derive accepts only the existing Compact field carriers"
    )]
    pub fn new<V: FieldCarrier + Clone>(
        name: &'static str,
        project: fn(&T) -> &V,
        set: Option<fn(&mut T, V)>,
    ) -> Self {
        Self {
            name,
            definition: V::inferred_type().map(|ty| FieldDef {
                host_policy: Some(HostFieldPolicy { readable: true }),
                visibility: Visibility::Public,
                name: name.into(),
                ty,
                mutable: set.is_some(),
            }),
            bind: Box::new(move |bindings, field| {
                let adapter = HostFieldBinding::new(move |value| Ok(V::clone(project(value))));
                let adapter = match set {
                    Some(set) => adapter
                        .with_setter(move |_, next| Ok(move |value: &mut T| set(value, next))),
                    None => adapter,
                };
                bindings.bind_field(field, adapter)
            }),
            payload: PhantomData,
        }
    }
}

pub(crate) trait FieldCarrier: Sized + 'static {
    fn inferred_type() -> Option<Ty> {
        None
    }

    fn matches(ty: &Ty) -> bool;

    fn encode(self) -> FieldValue;

    fn decode(value: FieldValue) -> Result<Self, HostFault>;
}

impl<T: Scalar> FieldCarrier for T {
    fn inferred_type() -> Option<Ty> {
        Some(Ty::builtin(T::TYPE))
    }

    fn matches(ty: &Ty) -> bool {
        matches!(ty.kind(), TyKind::Builtin(kind) if *kind == T::TYPE)
    }

    fn encode(self) -> FieldValue {
        FieldValue::Scalar(Scalar::encode(self))
    }

    fn decode(value: FieldValue) -> Result<Self, HostFault> {
        let FieldValue::Scalar(bits) = value else {
            return Err(HostFault::FieldBindingMismatch);
        };
        <T as Scalar>::decode(bits).ok_or(HostFault::InvalidScalar)
    }
}

impl FieldCarrier for String {
    fn inferred_type() -> Option<Ty> {
        Some(Ty::builtin(BuiltinType::String))
    }

    fn matches(ty: &Ty) -> bool {
        matches!(HostRefKind::for_type(ty), Some(HostRefKind::String))
    }

    fn encode(self) -> FieldValue {
        FieldValue::Ref(HostRefValue::String(self))
    }

    fn decode(value: FieldValue) -> Result<Self, HostFault> {
        match value {
            FieldValue::Ref(HostRefValue::String(text)) => Ok(text),
            _ => Err(HostFault::FieldBindingMismatch),
        }
    }
}

impl FieldCarrier for HostHandle {
    fn matches(ty: &Ty) -> bool {
        // The carrier is opaque; the store checks the exact declaration on
        // each transfer rather than inferring it from the Rust payload type.
        matches!(HostRefKind::for_type(ty), Some(HostRefKind::Handle))
    }

    fn encode(self) -> FieldValue {
        FieldValue::Ref(HostRefValue::Handle(self))
    }

    fn decode(value: FieldValue) -> Result<Self, HostFault> {
        match value {
            FieldValue::Ref(HostRefValue::Handle(handle)) => Ok(handle),
            _ => Err(HostFault::FieldBindingMismatch),
        }
    }
}

fn supported_field<'a>(
    id: &HostFieldRef,
    owner: &'a TypeDeclaration,
) -> Result<&'a FieldDef, HostFault> {
    let field = id.resolve(owner).map_err(|_| HostFault::InvalidField)?;
    if !field.host_policy.is_some_and(|policy| policy.readable) {
        return Err(HostFault::InvalidField);
    }
    if !scalar::supported(&field.ty) && HostRefKind::for_type(&field.ty).is_none() {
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
