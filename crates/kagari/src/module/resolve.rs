//! Freeze declarations after all providers are indexed. Only the binders retain Rust code.
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration,
    callable::{CallableImplementation, MethodPolicy},
    collection::CollectionDemand,
    executable::ExecutableModule,
    host::HostCallPolicy,
};
use kagari_runtime::{
    compact::{HostPackage, InstallError},
    native::provider::{Callback, ProviderIndex, RecordContract},
};
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param, TypeKind},
    language::binding,
    ty::{NominalTy, Ty, TyKind},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    result,
};

use super::{Binding, NativeModule, Prepare, ProviderSpec, RecordAuthorization, check_name, child};
use crate::{Error, Result};

pub(super) struct Callable {
    pub name: String,
    pub receiver: Option<String>,
    pub implementation: Implementation,
}

impl Callable {
    fn is_index(&self) -> bool {
        matches!(
            self.implementation,
            Implementation::Closure {
                mode: CallbackMode::Index,
                ..
            }
        )
    }

    fn sort_key(&self) -> (Option<&str>, bool, &str) {
        (self.receiver.as_deref(), self.is_index(), &self.name)
    }
}

pub(super) enum CallbackMode {
    Direct,
    Index,
    Projection(&'static str),
    Async,
    Pending,
}

impl CallbackMode {
    fn prepare(&self, providers: &ProviderIndex, name: &str, prepare: Prepare) -> Result<Callback> {
        let kind = match self {
            Self::Direct | Self::Index => {
                return prepare(providers).ok_or_else(|| {
                    Error::Configuration(format!(
                        "missing record registration or receiver in {name}"
                    ))
                });
            }
            Self::Projection(field) => {
                return prepare(providers).ok_or_else(|| {
                    Error::Configuration(format!("unregistered snapshot field type for {field}"))
                });
            }
            Self::Async if !providers.has_async_spawner() => {
                return Err(Error::Configuration(format!(
                    "async_func {name} requires EngineBuilder::with_async_spawner"
                )));
            }
            Self::Async => "async_func",
            Self::Pending => "pending_func",
        };
        prepare(providers).ok_or_else(|| {
            Error::Configuration(format!(
                "{kind} {name} requires detached owned inputs and results with registered record schemas"
            ))
        })
    }
}

pub(super) enum Implementation {
    Closure {
        mode: CallbackMode,
        prepare: Prepare,
    },
    Host {
        signature: Signature,
        policy: HostCallPolicy,
        bind: fn(&mut HostPackage<'_>, &DefinitionId) -> result::Result<(), InstallError>,
    },
}

pub(super) type Demands = BTreeMap<(DefinitionId, String), CollectionDemand>;

pub(super) struct TypeIndex {
    pub(super) demands: Demands,
    types: Types,
    providers: ProviderIndex,
}

impl TypeIndex {
    pub fn new(
        mut providers: ProviderIndex,
        modules: &mut [NativeModule],
        scripts: Vec<RecordAuthorization>,
        cancel: &CancellationToken,
    ) -> Result<(Self, Vec<RecordContract>)> {
        let mut demands = Demands::new();
        for module in modules.iter() {
            for receiver in &module.builder.receivers {
                cancel.check()?;
                (receiver.index)(&mut providers, &receiver.id)?;
            }
        }
        let mut owners = BTreeMap::new();
        let mut types = Types::default();
        for module in modules {
            cancel.check()?;
            module.resolve_views(&mut providers, cancel)?;
            module.resolve_values(&mut providers, &mut demands, cancel)?;
            if owners
                .insert(module.root.module(), &module.builder.names)
                .is_some()
            {
                return Err(Error::Configuration(format!(
                    "duplicate provider path {}",
                    module.builder.path
                )));
            }
            types.index(&module.builder.declarations);
        }
        for owner in owners.keys() {
            cancel.check()?;
            for (index, segment) in owner.segments().enumerate() {
                let parent = owner.prefix(index).expect("proper module prefix");
                if owners
                    .get(&parent)
                    .is_some_and(|symbols| symbols.contains(segment))
                {
                    return Err(Error::Configuration(format!(
                        "provider module conflicts with declaration {owner}"
                    )));
                }
            }
        }
        let mut records = Vec::with_capacity(scripts.len());
        for script in scripts {
            cancel.check()?;
            let graph = (script.prepare)(&script.owner, &providers)?;
            providers.insert(&graph)?;
            collect_demands(&graph, &mut demands)?;
            for (id, _, definition) in graph.declarations() {
                if owners.contains_key(id.module()) {
                    return Err(Error::Configuration(format!(
                        "script record conflicts with provider owner {id:?}"
                    )));
                }
                types.0.insert(id.clone(), definition.shape().kind);
            }
            records.push(graph);
        }
        Ok((
            Self {
                types,
                demands,
                providers,
            },
            records,
        ))
    }
}

/// Both callback resolution and contract import require the complete set of
/// declarations before they can check recursive or cross-module references.
/// Struct and value struct share a definition ID kind, not a storage category.
#[derive(Default)]
pub(super) struct Types(BTreeMap<DefinitionId, TypeKind>);

/// Only an immediate parameter of a synchronous free function can be a callback.
#[derive(Clone, Copy)]
pub(super) enum TypeUse {
    SyncFreeParameter,
    Value,
}

impl Types {
    pub(super) fn index(&mut self, declarations: &[TypeDeclaration]) {
        self.0.extend(
            declarations
                .iter()
                .map(|item| (item.declaration.clone(), item.definition.shape().kind)),
        );
    }

    #[cfg(feature = "source")]
    pub(super) fn is_native_storage(&self, id: &DefinitionId) -> bool {
        self.0.get(id) == Some(&TypeKind::NativeStorage)
    }

    fn declared(&self, nominal: &NominalTy, kind: TypeKind) -> bool {
        nominal.arguments.is_empty()
            && nominal.associated_types.is_empty()
            && self.0.get(&nominal.declaration) == Some(&kind)
    }

    fn validate_signature(&self, params: &[Ty], result: &Ty, param_use: TypeUse) -> Result<()> {
        for ty in params {
            self.validate(ty, param_use)?;
        }
        self.validate(result, TypeUse::Value)
    }

    pub(super) fn validate(&self, ty: &Ty, usage: TypeUse) -> Result<()> {
        let valid = match ty.kind() {
            TyKind::Builtin(_) => true,
            TyKind::Function { params, result } if matches!(usage, TypeUse::SyncFreeParameter) => {
                return self.validate_signature(params, result, TypeUse::Value);
            }
            TyKind::Array(element) => return self.validate(element, TypeUse::Value),
            TyKind::Tuple(elements) => {
                for ty in elements {
                    self.validate(ty, TypeUse::Value)?;
                }
                true
            }
            TyKind::Host(t) => self.declared(t, TypeKind::Host),
            TyKind::Struct(t) => self.declared(t, TypeKind::Struct),
            TyKind::ValueStruct(t) => self.declared(t, TypeKind::ValueStruct),
            TyKind::NativeObject(t) => self.declared(t, TypeKind::NativeStorage),
            TyKind::Enum(t) if t.arguments.is_empty() => self.declared(t, TypeKind::Enum),
            TyKind::Enum(t) => {
                for argument in &t.arguments {
                    self.validate(argument, TypeUse::Value)?;
                }
                t.associated_types.is_empty()
                    && match t.arguments.len() {
                        1 => t.declaration == binding::option_declaration(),
                        2 => t.declaration == binding::result_declaration(),
                        _ => false,
                    }
            }
            _ => false,
        };
        if !valid {
            return Err(Error::Configuration(format!(
                "missing or unsupported provider type {ty:?}"
            )));
        }
        Ok(())
    }
}

fn collect_demands(graph: &RecordContract, demands: &mut Demands) -> Result<()> {
    for demand in graph.collection_demands() {
        let key = (demand.owner.clone(), demand.field.clone());
        if let Some(previous) = demands.insert(key, demand.clone())
            && previous != *demand
        {
            return Err(Error::Configuration(format!(
                "conflicting adapter for {demand}"
            )));
        }
    }
    Ok(())
}

impl NativeModule {
    /// Resolve all explicit and implicit Value declarations after indexing
    /// opaque payloads. Only one binder may claim a given graph root.
    fn resolve_values(
        &mut self,
        providers: &mut ProviderIndex,
        demands: &mut Demands,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let builder = &mut self.builder;
        let mut seen = BTreeMap::new();
        for (&root, prepare) in &builder.values {
            cancel.check()?;
            let graph = prepare(&self.root, providers)?;
            let already_bound = seen.contains_key(root);
            providers.insert(&graph)?;
            collect_demands(&graph, demands)?;
            for (id, key, value) in graph.declarations() {
                cancel.check()?;
                let name = value.name.as_str();
                check_name(name)?;
                if let Some(&(carrier, index)) = seen.get(name) {
                    let previous: &TypeDeclaration = &builder.declarations[index];
                    if carrier != key
                        || previous.declaration != *id
                        || previous.definition != *value
                    {
                        return Err(Error::Configuration(format!(
                            "conflicting record declaration {name}"
                        )));
                    }
                    continue;
                }
                if already_bound
                    || (!builder.values.contains_key(name)
                        && !builder.names.insert(name.to_owned()))
                {
                    return Err(Error::Configuration(format!(
                        "conflicting record declaration {name}"
                    )));
                }
                let mut members = BTreeSet::new();
                for field in value
                    .fields
                    .iter()
                    .map(|f| &f.name)
                    .chain(value.variants.iter().map(|v| &v.name))
                {
                    check_name(field)?;
                    if !members.insert(field) {
                        return Err(Error::Configuration(format!(
                            "duplicate record member {name}::{field}"
                        )));
                    }
                }
                seen.insert(name.to_owned(), (key, builder.declarations.len()));
                builder.declarations.push(TypeDeclaration {
                    declaration: id.clone(),
                    definition: value.clone(),
                });
            }
            if !already_bound {
                builder
                    .bindings
                    .push(Box::new(move |package| package.bind_record_contract(graph)));
            }
        }
        Ok(())
    }

    pub(super) fn resolve(
        self,
        index: &TypeIndex,
        bindings: &mut Vec<Binding>,
        callbacks: &mut Vec<Binding>,
        cancel: &CancellationToken,
    ) -> Result<ProviderSpec> {
        let mut spec = ProviderSpec::new(self.root.module().clone());
        let mut builder = self.builder;
        builder
            .declarations
            .sort_unstable_by(|a, b| a.declaration.cmp(&b.declaration));
        for item in builder.declarations {
            cancel.check()?;
            for field in &item.definition.fields {
                if let Some(demand) = index
                    .demands
                    .get(&(item.declaration.clone(), field.name.clone()))
                {
                    if field.ty != demand.collection {
                        return Err(Error::Configuration(format!(
                            "invalid adapter field for {demand}"
                        )));
                    }
                    index.types.validate(&demand.entries, TypeUse::Value)?;
                } else {
                    index.types.validate(&field.ty, TypeUse::Value)?;
                }
            }
            for ty in item.definition.variants.iter().flat_map(|v| &v.payload) {
                index.types.validate(ty, TypeUse::Value)?;
            }
            #[cfg(feature = "source")]
            if index.providers.is_snapshot(&item.declaration) {
                spec.snapshots
                    .insert(item.definition.name.clone(), BTreeMap::new());
            }
            spec.declare(item)?;
        }
        bindings.append(&mut builder.bindings);
        // Source assigns impl occurrences in document order. Fix that order
        // before deriving method IDs so each binder keeps the same target.
        builder
            .callbacks
            .sort_unstable_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        let mut impls = BTreeMap::new();
        for function in builder.callbacks {
            cancel.check()?;
            let id = if let Some(receiver) = &function.receiver {
                let number = impls.len() as u32;
                let occurrence = *impls
                    .entry((receiver.clone(), function.is_index()))
                    .or_insert(number);
                #[cfg(feature = "source")]
                if function.is_index() {
                    spec.index_impls.insert(occurrence);
                }
                let owner = self
                    .root
                    .child(DefinitionKind::Impl, "", occurrence)
                    .map_err(|error| Error::Configuration(error.to_string()))?;
                child(&owner, DefinitionKind::Method, &function.name)?
            } else {
                child(&self.root, DefinitionKind::Function, &function.name)?
            };
            let (signature, receiver_access, host_policy) = match function.implementation {
                Implementation::Closure { mode, prepare } => {
                    let operation = mode.prepare(&index.providers, &function.name, prepare)?;
                    check_receiver(
                        &self.root,
                        function.receiver.as_deref(),
                        &function.name,
                        &operation,
                    )?;
                    #[cfg(feature = "source")]
                    if let CallbackMode::Projection(field) = mode {
                        let receiver = function.receiver.as_ref().expect("projection receiver");
                        let fields = spec.snapshots.get_mut(receiver).expect("indexed snapshot");
                        fields.insert(field.into(), spec.executable.native_declarations.len());
                    }
                    // A Future is legal only as the outer result of an async
                    // callback. Validate its payload like any other return type.
                    let (output, param_use) = match mode {
                        CallbackMode::Direct if function.receiver.is_none() => {
                            (&operation.signature().result, TypeUse::SyncFreeParameter)
                        }
                        CallbackMode::Direct
                        | CallbackMode::Projection(_)
                        | CallbackMode::Index => (&operation.signature().result, TypeUse::Value),
                        CallbackMode::Async | CallbackMode::Pending => {
                            let output = operation.future_output().ok_or_else(|| {
                                Error::Configuration(format!(
                                    "{} must return core::future::Future<R>",
                                    function.name
                                ))
                            })?;
                            (output, TypeUse::Value)
                        }
                    };
                    index.types.validate_signature(
                        &operation.signature().params,
                        output,
                        param_use,
                    )?;
                    let signature = operation.signature().clone();
                    let access = operation.receiver();
                    let policy = operation.host_policy().cloned();
                    let target = id.clone();
                    callbacks.push(Box::new(move |package| {
                        package.bind_callback(&target, operation)
                    }));
                    (signature, access, policy)
                }
                Implementation::Host {
                    signature,
                    policy,
                    bind,
                } => {
                    index.types.validate_signature(
                        &signature.params,
                        &signature.result,
                        TypeUse::Value,
                    )?;
                    let target = id.clone();
                    callbacks.push(Box::new(move |package| bind(package, &target)));
                    (signature, None, Some(policy))
                }
            };
            let method = function.receiver.is_some();
            let params = signature
                .params
                .into_iter()
                .enumerate()
                .map(|(position, ty)| {
                    let name = if method && position == 0 {
                        "self".into()
                    } else {
                        format!("arg{}", position - usize::from(method))
                    };
                    Param {
                        name,
                        ty,
                        mutable: false,
                    }
                })
                .collect();
            spec.executable.native_declarations.push(NativeDeclaration {
                function: FnDecl {
                    signature: FnSignatureCore {
                        name: function.name,
                        params,
                        return_type: signature.result,
                        generic_params: Vec::new(),
                        bounds: Vec::new(),
                    },
                    implementation: CallableImplementation::Native(id.clone()),
                    method_policy: MethodPolicy { receiver_access },
                    host_policy,
                },
                declaration: id,
                callable_requirements: Vec::new(),
                concrete_result: None,
            });
        }
        Ok(spec)
    }
}

fn check_receiver(
    owner: &DefinitionId,
    receiver: Option<&str>,
    method: &str,
    operation: &Callback,
) -> Result<()> {
    let first = operation.signature().params.first().map(Ty::kind);
    let (receiver, kind, actual, label) = match (
        receiver,
        operation.receiver(),
        operation.host_policy(),
        first,
    ) {
        (None, None, _, _) => return Ok(()),
        (Some(name), Some(_), None, Some(TyKind::NativeObject(target))) => (
            name,
            DefinitionKind::NativeType,
            &target.declaration,
            "Native",
        ),
        (Some(name), None, Some(_), Some(TyKind::Host(id))) => {
            (name, DefinitionKind::HostType, &id.declaration, "Host")
        }
        _ => {
            return Err(Error::Configuration(format!(
                "receiver policy mismatch for {method}"
            )));
        }
    };
    if child(owner, kind, receiver)? != *actual {
        return Err(Error::Configuration(format!(
            "incorrect {label} receiver for {receiver}::{method}"
        )));
    }
    Ok(())
}

impl ProviderSpec {
    fn new(identity: ModuleIdentity) -> Self {
        Self {
            executable: ExecutableModule {
                identity,
                native_declarations: Vec::new(),
                native_storage: Vec::new(),
                host_schemas: Vec::new(),
                host_fields: Vec::new(),
            },
            records: Vec::new(),
            #[cfg(feature = "source")]
            snapshots: BTreeMap::new(),
            #[cfg(feature = "source")]
            index_impls: BTreeSet::new(),
        }
    }
}
