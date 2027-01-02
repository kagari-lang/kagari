//! Host-defined modules. Keep declaration evidence independent of Rust callbacks.
#[cfg(feature = "source")]
mod contract;
#[cfg(feature = "source")]
pub(crate) mod fingerprint;
mod resolve;
#[cfg(feature = "source")]
mod source;
#[cfg(all(test, feature = "source", feature = "derive"))]
mod tests;
mod views;

use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    result,
};

use kagari_base::{
    cancellation::CancellationToken,
    identifier::{is_identifier, is_package_alias},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
#[cfg(feature = "source")]
use kagari_exec::declarations::collection::CollectionDemand;
use kagari_exec::declarations::{
    FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
    native::{NativeStorageLayout, snapshot_getter},
};
use kagari_runtime::{
    compact::{
        self, CompactProviders, DynamicCompletion, DynamicHostField, DynamicHostMethod, HostFn,
        HostPackage, HostType, InstallError, NativeCtx, NativeData, NativeFault, RecordDefinition,
        SnapshotFields, ValType, Value,
    },
    native::{
        managed::{NativeIdentity, native_type},
        provider::{
            self, Async, Callback, Context, IntoCallback, Method, Pending, Plain, ProviderIndex,
            RecordContract,
        },
        shared::{Shared, SharedType, projection::ViewRegistration},
    },
};
#[cfg(feature = "source")]
use kagari_source::source_database::SourceSnapshot;
#[cfg(feature = "std-collections")]
use kagari_stdlib::namespaces;
#[cfg(feature = "source")]
use std::sync::Arc;

use self::resolve::{Callable, CallbackMode, Implementation, TypeIndex};
use crate::{Error, Result};

#[cfg(feature = "std-collections")]
pub(crate) fn map_target() -> (&'static str, DefinitionId) {
    let target = DefinitionId::root(namespaces::type_owner("HashMap"))
        .and_then(|owner| owner.child(DefinitionKind::Struct, "HashMap", 0))
        .expect("standard map declaration");
    ("std::collections::HashMap", target)
}

/// Portable, callback-free declarations of the modules registered by one engine.
///
/// The contract carries schemas and borrowing policies. Installing or executing
/// Rust code still requires independent bindings in the receiving engine.
#[cfg(feature = "source")]
#[derive(Clone, Debug)]
pub struct HostContract {
    specs: Arc<[ProviderSpec]>,
    demands: Arc<[CollectionDemand]>,
    fingerprint: [u8; 32],
}

/// A set of independently built modules. A bundle cannot alter engine policy.
pub trait NativeBundle {
    fn modules(self) -> Result<Vec<NativeModule>>;
}

/// A locally validated module. Cross-module references resolve at engine build.
pub struct NativeModule {
    root: DefinitionId,
    builder: ModuleBuilder,
}

impl NativeModule {
    /// Start one module at a canonical package or package-qualified module path.
    pub fn builder(path: impl Into<String>) -> ModuleBuilder {
        ModuleBuilder {
            path: path.into(),
            names: BTreeSet::new(),
            methods: BTreeSet::new(),
            declarations: Vec::new(),
            callbacks: Vec::new(),
            values: BTreeMap::new(),
            views: BTreeMap::new(),
            receivers: Vec::new(),
            bindings: Vec::new(),
        }
    }
}

type Binding =
    Box<dyn FnOnce(&mut HostPackage<'_>) -> result::Result<(), InstallError> + Send + Sync>;
type Prepare = Box<dyn FnOnce(&ProviderIndex) -> Option<Callback> + Send + Sync>;

type PrepareValue =
    fn(&DefinitionId, &ProviderIndex) -> result::Result<RecordContract, InstallError>;

struct ReceiverRegistration {
    id: DefinitionId,
    index: fn(&mut ProviderIndex, &DefinitionId) -> result::Result<(), InstallError>,
}

/// Builds one provider. Explicit names are reserved immediately. Nested
/// declarations resolve after all modules have contributed their Native types.
pub struct ModuleBuilder {
    path: String,
    names: BTreeSet<String>,
    methods: BTreeSet<(String, String)>,
    declarations: Vec<TypeDeclaration>,
    callbacks: Vec<Callable>,
    values: BTreeMap<&'static str, PrepareValue>,
    views: BTreeMap<(&'static str, &'static str), Vec<ViewRegistration>>,
    receivers: Vec<ReceiverRegistration>,
    bindings: Vec<Binding>,
}

impl ModuleBuilder {
    /// Register a synchronous closure with up to sixteen script arguments.
    /// An optional `&CancellationToken` followed by optional `ActorData<&T>`
    /// or `ActorData<&mut T>` precedes those arguments. Loans cannot escape.
    ///
    /// ```compile_fail,E0521
    /// use kagari::{ActorData, ModuleBuilder};
    /// fn retain(m: &mut ModuleBuilder) {
    ///     let _ = m.func("retain", |ActorData(s): ActorData<&mut i32>| {
    ///         std::thread::spawn(move || *s += 1);
    ///     });
    /// }
    /// ```
    ///
    /// ```compile_fail,E0277
    /// use kagari::{ActorData, ModuleBuilder, advanced::CancellationToken};
    /// fn register(m: &mut ModuleBuilder) {
    ///     let _ = m.func("wrong", |_: ActorData<&i32>, _: &CancellationToken| ());
    /// }
    /// ```
    ///
    /// ```compile_fail,E0277
    /// use kagari::{ActorData, ModuleBuilder};
    /// fn register(m: &mut ModuleBuilder) {
    ///     let _ = m.func("wrong", |_: i32, _: ActorData<&mut i32>| ());
    /// }
    /// ```
    ///
    /// Owned arguments are converted before lending strings and dense numeric
    /// arrays (`&[T]` or `&mut [T]`). Two views of one array conflict if either
    /// writes. The call then fails before the closure runs. Completed writes
    /// survive a later failure. Views are valid only during the call.
    ///
    /// ```compile_fail,E0521
    /// use kagari::ModuleBuilder;
    /// fn retain(module: &mut ModuleBuilder) {
    ///     let _ = module.func("retain", |data: &[u8]| {
    ///         std::thread::spawn(move || println!("{}", data.len()));
    ///     });
    /// }
    /// ```
    ///
    /// Registered Host arguments may borrow payloads for this call only.
    /// Returning an opaque managed payload with a Host loan is rejected.
    ///
    /// ```compile_fail
    /// use kagari::{ModuleBuilder, advanced::ManagedOutput};
    /// use kagari_derive::{HostType, NativeType};
    /// #[derive(HostType)]
    /// struct Player { hp: i32 }
    /// #[derive(NativeType)]
    /// struct Token { id: i32 }
    /// fn reject(m: &mut ModuleBuilder) {
    ///     let _ = m.func("reject", |_: i32, _: &Player| -> ManagedOutput<Token> { unreachable!() });
    /// }
    /// ```
    pub fn func<A>(&mut self, name: &str, callback: impl IntoCallback<Plain, A>) -> Result<()> {
        self.callback(CallbackMode::Direct, None, name, callback)
    }

    /// Register a synchronous context callback from exact descriptors, without a parser.
    /// Accepts built-ins and `ValType::callback` inputs. Strings arrive as `Value::StringRoot`;
    /// return a lease from this actor or an owned `Value::String`. The callback has
    /// the same effects as [`Self::func_with_ctx`], independent of its signature.
    pub fn dynamic_func(
        &mut self,
        name: &str,
        params: &[ValType],
        result: ValType,
        callback: impl Fn(&mut NativeCtx<'_, '_>, &[Value]) -> result::Result<Value, NativeFault>
        + Send
        + Sync
        + 'static,
    ) -> Result<()> {
        let operation = Callback::dynamic(params, result, callback).ok_or_else(|| {
            Error::Configuration(format!("unsupported dynamic provider signature for {name}"))
        })?;
        self.register_callback(
            CallbackMode::Direct,
            None,
            name,
            Box::new(move |_| Some(operation)),
        )
    }

    /// Register a cold Future backed by a Rust future. The callback accepts an
    /// optional leading cancellation token and owned arguments. Engine build
    /// requires [`EngineBuilder::with_async_spawner`](crate::EngineBuilder::with_async_spawner)
    /// and checks that all inputs and the result can leave the actor.
    pub fn async_func<A>(
        &mut self,
        name: &str,
        callback: impl IntoCallback<Async, A>,
    ) -> Result<()> {
        self.callback(CallbackMode::Async, None, name, callback)
    }

    /// Register a cold Future backed by a host queue. The callback receives
    /// a completion endpoint, a producer cancellation token and owned arguments.
    /// Engine build checks the same detached types as [`Self::async_func`].
    /// The host is responsible for scheduling the producer.
    pub fn pending_func<A>(
        &mut self,
        name: &str,
        callback: impl IntoCallback<Pending, A>,
    ) -> Result<()> {
        self.callback(CallbackMode::Pending, None, name, callback)
    }

    /// Register a cold Future with an exact built-in signature. The first drive
    /// passes owned values (including `Value::String`), a producer cancellation
    /// token and an exclusive endpoint. Actor-local leases are not supported.
    pub fn dynamic_pending_func(
        &mut self,
        name: &str,
        params: &[ValType],
        result: ValType,
        callback: impl Fn(Vec<Value>, CancellationToken, DynamicCompletion) + Send + Sync + 'static,
    ) -> Result<()> {
        let operation = Callback::dynamic_pending(params, result, callback).ok_or_else(|| {
            Error::Configuration(format!("unsupported dynamic pending signature for {name}"))
        })?;
        self.register_callback(
            CallbackMode::Pending,
            None,
            name,
            Box::new(move |_| Some(operation)),
        )
    }

    /// Register a checked Native context closure with up to sixteen other arguments.
    ///
    /// A context callback cannot take a direct slice across VM access.
    ///
    /// ```compile_fail,E0277
    /// use kagari::{ModuleBuilder, NativeCtx};
    /// fn install(module: &mut ModuleBuilder) {
    ///     let _ = module.func_with_ctx("fill", |_: &mut NativeCtx<'_, '_>, dst: &mut [u8]| {
    ///         dst.fill(0);
    ///     });
    /// }
    /// ```
    pub fn func_with_ctx<A>(
        &mut self,
        name: &str,
        callback: impl IntoCallback<Context, A>,
    ) -> Result<()> {
        self.callback(CallbackMode::Direct, None, name, callback)
    }

    /// Borrow an installed Native or Host payload for a synchronous method. Accept a
    /// shared or exclusive receiver, an optional leading cancellation token and
    /// up to sixteen user arguments. The receiver supplies its declaration name.
    /// A Shared snapshot never grants an exclusive receiver.
    ///
    /// ```compile_fail,E0277
    /// use kagari::ModuleBuilder;
    /// use kagari_derive::SharedType;
    /// #[derive(SharedType)]
    /// struct Skill { damage: i32 }
    /// fn install(module: &mut ModuleBuilder) {
    ///     let _ = module.method("reset", |s: &mut Skill| s.damage = 0);
    /// }
    /// ```
    pub fn method<A>(&mut self, name: &str, callback: impl IntoCallback<Method, A>) -> Result<()> {
        let receiver = callback.receiver_name().ok_or_else(|| {
            Error::Configuration(format!("missing receiver declaration for {name}"))
        })?;
        self.callback(CallbackMode::Direct, Some(receiver), name, callback)
    }

    fn callback<M, A>(
        &mut self,
        mode: CallbackMode,
        receiver: Option<&str>,
        name: &str,
        callback: impl IntoCallback<M, A>,
    ) -> Result<()> {
        self.register_callback(
            mode,
            receiver,
            name,
            Box::new(move |index| callback.prepare(index)),
        )
    }

    fn register_callback(
        &mut self,
        mode: CallbackMode,
        receiver: Option<&str>,
        name: &str,
        prepare: Prepare,
    ) -> Result<()> {
        if let Some(receiver) = receiver {
            check_name(receiver)?;
            check_name(name)?;
            if !self.methods.insert((receiver.into(), name.into())) {
                return Err(Error::Configuration(format!(
                    "duplicate method {receiver}::{name}"
                )));
            }
        } else {
            self.reserve(name)?;
        }
        self.callbacks.push(Callable {
            name: name.into(),
            receiver: receiver.map(str::to_owned),
            implementation: Implementation::Closure { mode, prepare },
        });
        Ok(())
    }

    /// Register an advanced Host callback with its explicit handle and loan policies.
    pub fn host_func<N: HostFn>(&mut self, name: &str) -> Result<()> {
        self.reserve(name)?;
        let (signature, policy) = provider::host_callback::<N>();
        self.callbacks.push(Callable {
            name: name.into(),
            receiver: None,
            implementation: Implementation::Host {
                signature,
                policy,
                bind: |package, id| package.bind_host_native::<N>(id),
            },
        });
        Ok(())
    }

    /// Declare an external type in this module and install its checked field adapters.
    /// Reject an explicit Host path that names a different declaration.
    pub fn host_type<T: HostType>(&mut self) -> Result<()> {
        let name = T::NAME;
        if let Some(path) = T::PATH
            && path.rsplit_once("::") != Some((self.path.as_str(), name))
        {
            return Err(Error::Configuration(format!(
                "Host target {path} differs from {}::{name}",
                self.path
            )));
        }
        let id = child(&owner(&self.path)?, DefinitionKind::HostType, name)?;
        let fields = T::host_fields();
        self.declare_host(
            &id,
            name,
            fields.iter().map(|field| field.definition().cloned()),
        )?;
        self.receivers.push(ReceiverRegistration {
            id: id.clone(),
            index: ProviderIndex::insert_host::<T>,
        });
        self.bindings.push(Box::new(move |package| {
            package.bind_sdk_host_fields(&id, fields).map(|_| ())
        }));
        Ok(())
    }

    /// Declare a Host schema selected by its nominal path, not by `T`. Multiple
    /// declarations may share one payload representation.
    pub fn dynamic_host_type<T: Any + Send>(
        &mut self,
        name: &str,
        fields: Vec<DynamicHostField<T>>,
    ) -> Result<()> {
        let id = child(&owner(&self.path)?, DefinitionKind::HostType, name)?;
        self.declare_host(&id, name, fields.iter().map(DynamicHostField::definition))?;
        self.bindings.push(Box::new(move |package| {
            package.bind_dynamic_host(&id, fields)
        }));
        Ok(())
    }

    /// Register a non-reentrant method with a shared or exclusive receiver.
    /// `params` excludes the receiver. String arguments and results are owned.
    pub fn dynamic_host_method<T: Any + Send>(
        &mut self,
        receiver: &str,
        name: &str,
        params: &[ValType],
        result: ValType,
        method: DynamicHostMethod<T>,
    ) -> Result<()> {
        let id = child(&owner(&self.path)?, DefinitionKind::HostType, receiver)?;
        let callback = method.callback(id, params, result).ok_or_else(|| {
            Error::Configuration(format!(
                "unsupported Host method signature for {receiver}::{name}"
            ))
        })?;
        self.register_callback(
            CallbackMode::Direct,
            Some(receiver),
            name,
            Box::new(move |_| Some(callback)),
        )
    }

    fn declare_host(
        &mut self,
        id: &DefinitionId,
        name: &str,
        fields: impl Iterator<Item = Option<FieldDef>>,
    ) -> Result<()> {
        let mut definition = definition(
            name,
            TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
            }),
        );
        let mut seen = BTreeSet::new();
        for field in fields {
            let field = field
                .ok_or_else(|| Error::Configuration(format!("ambiguous Host field in {name}")))?;
            check_name(&field.name)?;
            if !seen.insert(field.name.clone()) {
                return Err(Error::Configuration(format!(
                    "duplicate field {name}.{}",
                    field.name
                )));
            }
            definition.fields.push(field);
        }
        self.reserve(name)?;
        self.declarations.push(TypeDeclaration {
            declaration: id.clone(),
            definition,
        });
        Ok(())
    }

    /// Declare an opaque exact Native target with edge-free Rust payloads.
    pub fn native_type<T: NativeData + NativeIdentity>(&mut self) -> Result<()> {
        self.payload::<T>(ProviderIndex::insert_native::<T>, |package, id| {
            package.bind_native_storage::<T>(id)
        })
    }

    /// Install an immutable Rust snapshot under the record's script name.
    /// Each actor retains a separate handle. Shared receivers only lend `&T`.
    /// An exact path supplied by the derive must match this module.
    pub fn shared_type<T: SharedType>(&mut self) -> Result<()> {
        let mut fields = SnapshotFields::new();
        T::fields(&mut fields);
        let mut names = BTreeSet::new();
        let mut getters = Vec::new();
        let mut views = BTreeMap::new();
        for (field, prepare, nested) in fields.into_fields() {
            if !nested.is_empty() {
                views.insert((T::NAME, field), nested);
            }
            check_name(field)?;
            let name = snapshot_getter(field);
            let key = (T::NAME.to_owned(), name.clone());
            if self.methods.contains(&key) || !names.insert(key) {
                return Err(Error::Configuration(format!(
                    "duplicate snapshot projection {}::{field}",
                    T::NAME
                )));
            }
            getters.push(Callable {
                name,
                receiver: Some(T::NAME.into()),
                implementation: Implementation::Closure {
                    mode: CallbackMode::Projection(field),
                    prepare,
                },
            });
        }
        self.payload::<Shared<T>>(ProviderIndex::insert_native::<Shared<T>>, |package, id| {
            package.bind_native_storage::<Shared<T>>(id)
        })?;
        self.views.extend(views);
        self.methods.extend(names);
        self.callbacks.extend(getters);
        Ok(())
    }

    fn payload<T: NativeIdentity>(
        &mut self,
        index: fn(&mut ProviderIndex, &DefinitionId) -> result::Result<(), InstallError>,
        bind: fn(&mut HostPackage<'_>, &DefinitionId) -> result::Result<(), InstallError>,
    ) -> Result<()> {
        let name = T::NAME;
        check_name(name)?;
        let id = child(&owner(&self.path)?, DefinitionKind::NativeType, name)?;
        if native_type::<T>(&id).is_none() {
            return Err(Error::Configuration(format!(
                "Native target differs from {}::{name}",
                self.path
            )));
        }
        self.reserve(name)?;
        self.declarations.push(TypeDeclaration {
            declaration: id.clone(),
            definition: definition(
                name,
                TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
            ),
        });
        self.receivers.push(ReceiverRegistration {
            id: id.clone(),
            index,
        });
        self.bindings
            .push(Box::new(move |package| bind(package, &id)));
        Ok(())
    }

    /// Declare a provider value type and authorize conversions for its nested records.
    /// A nested type may also be declared explicitly once, in either order.
    /// Engine construction checks nested fields against the resolved installation.
    pub fn value_type<T: RecordDefinition>(&mut self) -> Result<()> {
        self.reserve(T::NAME)?;
        self.values.insert(T::NAME, RecordContract::prepare::<T>);
        Ok(())
    }

    fn reserve(&mut self, name: &str) -> Result<()> {
        check_name(name)?;
        if !self.names.insert(name.into()) {
            return Err(Error::Configuration(format!(
                "duplicate declaration {}::{name}",
                self.path
            )));
        }
        Ok(())
    }

    /// Apply an independent registration helper to this module.
    pub fn extend(&mut self, configure: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        configure(self)
    }

    /// Finish local validation; all modules are indexed together at installation.
    pub fn build(self) -> Result<NativeModule> {
        let root = owner(&self.path)?;
        // Keep diagnostics in name order without reordering receiver installation.
        let mut missing = BTreeSet::new();
        for (receiver, _) in &self.methods {
            missing.insert(receiver.as_str());
        }
        for entry in &self.declarations {
            if missing.is_empty() {
                break;
            }
            if let Some(name) = entry.declaration.name() {
                missing.remove(name);
            }
        }
        if let Some(receiver) = missing.first() {
            return Err(Error::Configuration(format!(
                "unknown Native or Host receiver {receiver}"
            )));
        }
        Ok(NativeModule {
            root,
            builder: self,
        })
    }
}

fn definition(name: &str, kind: TypeDefKind) -> TypeDef {
    TypeDef {
        name: name.into(),
        kind,
        generic_params: Vec::new(),
        bounds: Vec::new(),
        fields: Vec::new(),
        variants: Vec::new(),
    }
}

fn check_name(name: &str) -> Result<()> {
    if !is_identifier(name) || name == "_" {
        return Err(Error::Configuration(format!(
            "invalid declaration name {name:?}"
        )));
    }
    Ok(())
}

fn child(owner: &DefinitionId, kind: DefinitionKind, name: &str) -> Result<DefinitionId> {
    owner
        .child(kind, name, 0)
        .map_err(|error| Error::Configuration(error.to_string()))
}

pub(crate) fn owner(path: &str) -> Result<DefinitionId> {
    let mut parts = path.split("::");
    let package = parts.next().unwrap_or_default();
    if !is_package_alias(package) || matches!(package, "core" | "alloc" | "std") {
        return Err(Error::Configuration(format!(
            "invalid or reserved provider package {package:?}"
        )));
    }
    let module = ModuleIdentity::new(package, parts)
        .map_err(|error| Error::Configuration(error.to_string()))?;
    module
        .validate_source()
        .map_err(|error| Error::Configuration(error.to_string()))?;
    DefinitionId::root(module).map_err(|error| Error::Configuration(error.to_string()))
}

pub(crate) struct RecordAuthorization {
    owner: DefinitionId,
    prepare: PrepareValue,
}

pub(crate) fn authorize_value<T: RecordDefinition>() -> Result<RecordAuthorization> {
    let (path, name) = T::PATH
        .and_then(|path| path.rsplit_once("::"))
        .ok_or_else(|| {
            Error::Configuration("script record authorization requires a full path".into())
        })?;
    check_name(name)?;
    Ok(RecordAuthorization {
        owner: owner(path)?,
        prepare: RecordContract::prepare::<T>,
    })
}

/// Callback-free facts for one resolved module. Rust bindings remain separate.
#[derive(Debug)]
struct ProviderSpec {
    executable: ExecutableModule,
    records: Vec<TypeDeclaration>,
    /// Native storage remains opaque in the VM. Preserve its read-only
    /// ownership policy for the provider contract even without methods.
    #[cfg(feature = "source")]
    snapshots: BTreeMap<String, BTreeMap<String, usize>>,
    /// These impl occurrences implement the language Index protocol.
    #[cfg(feature = "source")]
    index_impls: BTreeSet<u32>,
}

pub(crate) struct Installation {
    pub(crate) engine: compact::Engine,
    #[cfg(feature = "source")]
    pub(crate) source: Option<RegisteredSource>,
}

#[cfg(feature = "source")]
pub(crate) struct RegisteredSource {
    pub(crate) snapshot: SourceSnapshot,
    pub(crate) evidence: Vec<ExecutableModule>,
    pub(crate) contract: Option<HostContract>,
    pub(crate) demands: Vec<CollectionDemand>,
}

pub(crate) fn install(
    index: ProviderIndex,
    providers: CompactProviders,
    mut modules: Vec<NativeModule>,
    records: Vec<RecordAuthorization>,
    cancel: &CancellationToken,
) -> Result<Installation> {
    cancel.check()?;
    modules.sort_by(|a, b| a.root.cmp(&b.root));
    let (index, records) = TypeIndex::new(index, &mut modules, records, cancel)?;
    let mut bindings = Vec::new();
    let mut callbacks = Vec::new();
    let mut specs = Vec::new();
    for module in modules {
        cancel.check()?;
        specs.push(module.resolve(&index, &mut bindings, &mut callbacks, cancel)?);
    }
    #[cfg(feature = "source")]
    let source = if specs.is_empty() && index.demands.is_empty() {
        None
    } else {
        let snapshot = source::render(&specs, &index.demands, cancel)?;
        let demands = index.demands.into_values().collect::<Vec<_>>();
        Some((snapshot, demands))
    };
    #[cfg(feature = "source")]
    let evidence = specs
        .iter()
        .map(|spec| spec.executable.clone())
        .collect::<Vec<_>>();
    #[cfg(not(feature = "source"))]
    let evidence = specs
        .into_iter()
        .map(|spec| spec.executable)
        .collect::<Vec<_>>();
    let (engine, ()) =
        HostPackage::install_with_providers(providers, &evidence, cancel, |package| {
            for binding in bindings.into_iter().chain(callbacks) {
                if cancel.check().is_err() {
                    return Err(InstallError::Cancelled);
                }
                binding(package)?;
            }
            for contract in records {
                package.bind_record_contract(contract)?;
            }
            Ok(())
        })?;
    #[cfg(feature = "source")]
    let source = if let Some((snapshot, demands)) = source {
        let contract = (!specs.is_empty())
            .then(|| HostContract::registered(specs, &demands, cancel))
            .transpose()?;
        Some(RegisteredSource {
            demands,
            snapshot,
            evidence,
            contract,
        })
    } else {
        None
    };
    Ok(Installation {
        engine,
        #[cfg(feature = "source")]
        source,
    })
}

impl ProviderSpec {
    fn declare(&mut self, item: TypeDeclaration) -> Result<()> {
        match item.definition.kind {
            TypeDefKind::Host(_) => {
                for field in &item.definition.fields {
                    let id = child(&item.declaration, DefinitionKind::Field, &field.name)?;
                    let field = HostFieldRef::new(id)
                        .map_err(|error| Error::Configuration(error.to_string()))?;
                    self.executable.host_fields.push(field);
                }
                self.executable.host_schemas.push(item);
            }
            TypeDefKind::NativeStorage(_) => self.executable.native_storage.push(item),
            _ => self.records.push(item),
        }
        Ok(())
    }
}
