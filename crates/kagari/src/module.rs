//! Host-defined modules. Keep declaration evidence independent of Rust callbacks.
#[cfg(feature = "source")]
pub(crate) mod fingerprint;
mod resolve;
#[cfg(feature = "source")]
mod source;
#[cfg(all(test, feature = "source", feature = "derive"))]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    result,
};

use kagari_base::{
    cancellation::CancellationToken,
    identifier::{is_identifier, is_package_alias},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
    native::NativeStorageLayout,
};
use kagari_runtime::{
    compact::{
        self, CompactProviders, DtoDefinition, HostFn, HostPackage, HostType, InstallError,
        ManagedType, NativeData,
    },
    native::provider::{self, Callback, Context, DtoContract, IntoCallback, Method, Plain},
};
#[cfg(feature = "source")]
use kagari_source::source_database::SourceSnapshot;

use self::resolve::{Callable, Implementation, TypeIndex};
use crate::{Error, Result};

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
            names: BTreeMap::new(),
            methods: BTreeSet::new(),
            declarations: Vec::new(),
            callbacks: Vec::new(),
            dtos: Vec::new(),
            bindings: Vec::new(),
        }
    }
}

type Binding =
    Box<dyn FnOnce(&mut HostPackage<'_>) -> result::Result<(), InstallError> + Send + Sync>;
type Prepare = Box<dyn FnOnce(&TypeIndex) -> Option<Callback> + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeclarationOrigin {
    Explicit,
    NestedValue,
}

/// Builds a single provider. All registration methods reject invalid or
/// conflicting local declarations before adding them.
pub struct ModuleBuilder {
    path: String,
    names: BTreeMap<String, DeclarationOrigin>,
    methods: BTreeSet<(String, String)>,
    declarations: Vec<TypeDeclaration>,
    callbacks: Vec<Callable>,
    dtos: Vec<DtoContract>,
    bindings: Vec<Binding>,
}

impl ModuleBuilder {
    /// Register a closure with up to eight arguments. Owned arguments are converted before
    /// lending call-local strings; neither borrowed data nor VM access escapes.
    pub fn func<A>(&mut self, name: &str, callback: impl IntoCallback<Plain, A>) -> Result<()> {
        self.callback(None, name, callback)
    }

    /// Register a checked Native context closure with up to eight other arguments.
    pub fn func_with_ctx<A>(
        &mut self,
        name: &str,
        callback: impl IntoCallback<Context, A>,
    ) -> Result<()> {
        self.callback(None, name, callback)
    }

    /// Bind a method borrowing an installed opaque Native payload. Accept a
    /// shared or exclusive receiver, an optional leading cancellation token and
    /// up to six user arguments.
    pub fn method<A>(
        &mut self,
        receiver: &str,
        name: &str,
        callback: impl IntoCallback<Method, A>,
    ) -> Result<()> {
        self.callback(Some(receiver), name, callback)
    }

    fn callback<M, A>(
        &mut self,
        receiver: Option<&str>,
        name: &str,
        callback: impl IntoCallback<M, A>,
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
            implementation: Implementation::Closure(Box::new(move |index| {
                callback.prepare(&index.dtos)
            })),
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

    /// Declare external fields and install their checked Rust adapters.
    pub fn host_type<T: HostType>(&mut self, name: &str) -> Result<()> {
        let id = child(&owner(&self.path)?, DefinitionKind::HostType, name)?;
        let fields = T::host_fields();
        let mut definition = definition(
            name,
            TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Metadata,
            }),
        );
        let mut seen = BTreeSet::new();
        for field in &fields {
            let field = field
                .definition()
                .ok_or_else(|| Error::Configuration(format!("ambiguous Host field in {name}")))?;
            check_name(&field.name)?;
            if !seen.insert(&field.name) {
                return Err(Error::Configuration(format!(
                    "duplicate field {name}.{}",
                    field.name
                )));
            }
            definition.fields.push(field.clone());
        }
        self.reserve(name)?;
        self.declarations.push(TypeDeclaration {
            declaration: id.clone(),
            definition,
        });
        self.bindings.push(Box::new(move |package| {
            package.bind_host_fields(&id, fields).map(|_| ())
        }));
        Ok(())
    }

    /// Declare an opaque exact Native target with edge-free Rust payloads.
    pub fn native_type<T: NativeData + ManagedType>(&mut self, name: &str) -> Result<()> {
        let id = child(&owner(&self.path)?, DefinitionKind::NativeType, name)?;
        if T::TARGET.declaration() != id || !T::type_arguments().is_empty() {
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
        self.bindings.push(Box::new(move |package| {
            package.bind_native_storage::<T>(&id)
        }));
        Ok(())
    }

    /// Declare a provider value type and authorize conversions for its nested DTOs.
    /// A nested type may also be declared explicitly once, in either order.
    /// Reject conflicting schemas or carriers before changing the builder.
    pub fn value_type<T: DtoDefinition>(&mut self) -> Result<()> {
        let contract = DtoContract::prepare::<T>(&owner(&self.path)?)?;
        let mut additions = BTreeMap::new();
        for (id, key, value) in contract.declarations() {
            let name = value.name.as_str();
            check_name(name)?;
            if self.names.contains_key(name) {
                let existing = self.dtos.iter().flat_map(DtoContract::declarations).any(
                    |(registered, rust_type, definition)| {
                        registered == id && rust_type == key && definition == value
                    },
                );
                if !existing {
                    return Err(Error::Configuration(format!(
                        "conflicting DTO declaration {name}"
                    )));
                }
                continue;
            }
            let mut names = BTreeSet::new();
            for field in value
                .fields
                .iter()
                .map(|f| &f.name)
                .chain(value.variants.iter().map(|v| &v.name))
            {
                check_name(field)?;
                if !names.insert(field) {
                    return Err(Error::Configuration(format!(
                        "duplicate DTO member {name}::{field}"
                    )));
                }
            }
            if additions
                .insert(
                    name.to_owned(),
                    TypeDeclaration {
                        declaration: id.clone(),
                        definition: value.clone(),
                    },
                )
                .is_some()
            {
                return Err(Error::Configuration(format!("duplicate DTO type {name}")));
            }
        }
        // An earlier root may have installed this entire graph already.
        // Promote its nested declaration once, without binding the root twice.
        if let Some(origin) = self.names.get_mut(T::NAME) {
            if !additions.is_empty() || *origin != DeclarationOrigin::NestedValue {
                return Err(Error::Configuration(format!(
                    "conflicting DTO declaration {}",
                    T::NAME
                )));
            }
            *origin = DeclarationOrigin::Explicit;
            return Ok(());
        }
        self.names.extend(additions.keys().map(|name| {
            let origin = if name == T::NAME {
                DeclarationOrigin::Explicit
            } else {
                DeclarationOrigin::NestedValue
            };
            (name.clone(), origin)
        }));
        self.declarations.extend(additions.into_values());
        self.dtos.push(contract);
        Ok(())
    }

    fn reserve(&mut self, name: &str) -> Result<()> {
        check_name(name)?;
        if self.names.contains_key(name) {
            return Err(Error::Configuration(format!(
                "duplicate declaration {}::{name}",
                self.path
            )));
        }
        self.names.insert(name.into(), DeclarationOrigin::Explicit);
        Ok(())
    }

    /// Apply an independent registration helper to this module.
    pub fn extend(&mut self, configure: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        configure(self)
    }

    /// Finish local validation; all modules are indexed together at installation.
    pub fn build(self) -> Result<NativeModule> {
        let root = owner(&self.path)?;
        for (receiver, _) in &self.methods {
            if !self.declarations.iter().any(|d| {
                d.definition.name == *receiver
                    && matches!(d.definition.kind, TypeDefKind::NativeStorage(_))
            }) {
                return Err(Error::Configuration(format!(
                    "unknown Native receiver {receiver}"
                )));
            }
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

pub(crate) struct DtoAuthorization(DtoContract);

pub(crate) fn authorize_dto<T: DtoDefinition>() -> Result<DtoAuthorization> {
    let (path, name) = T::PATH
        .and_then(|path| path.rsplit_once("::"))
        .ok_or_else(|| {
            Error::Configuration("script DTO authorization requires a full path".into())
        })?;
    check_name(name)?;
    Ok(DtoAuthorization(DtoContract::prepare::<T>(&owner(path)?)?))
}

/// Callback-free facts for one resolved module. Rust bindings remain separate.
struct ProviderSpec {
    executable: ExecutableModule,
    dtos: Vec<TypeDeclaration>,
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
    pub(crate) fingerprint: [u8; 32],
}

pub(crate) fn install(
    providers: CompactProviders,
    mut modules: Vec<NativeModule>,
    dtos: Vec<DtoAuthorization>,
    cancel: &CancellationToken,
) -> Result<Installation> {
    cancel.check()?;
    modules.sort_by(|a, b| a.root.cmp(&b.root));
    let index = TypeIndex::new(&modules, &dtos, cancel)?;
    let mut bindings = Vec::new();
    let mut callbacks = Vec::new();
    let mut specs = Vec::new();
    for module in modules {
        cancel.check()?;
        specs.push(module.resolve(&index, &mut bindings, &mut callbacks, cancel)?);
    }
    #[cfg(feature = "source")]
    let source = if specs.is_empty() {
        None
    } else {
        Some((
            source::render(&specs, cancel)?,
            fingerprint::registered(&specs, cancel)?,
        ))
    };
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
            for DtoAuthorization(contract) in dtos {
                package.bind_dto_contract(contract)?;
            }
            Ok(())
        })?;
    Ok(Installation {
        engine,
        #[cfg(feature = "source")]
        source: source.map(|(snapshot, fingerprint)| RegisteredSource {
            snapshot,
            evidence,
            fingerprint,
        }),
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
            _ => self.dtos.push(item),
        }
        Ok(())
    }
}
