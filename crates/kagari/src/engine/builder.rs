//! Per-engine provider selection and actor defaults.
#[cfg(feature = "source")]
use super::{source::cache::Policy, source_providers::SourceProviders};
#[cfg(any(
    feature = "source",
    feature = "std-io",
    all(feature = "jit", not(target_family = "wasm"))
))]
use crate::Error;
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use crate::JitMode;
use crate::{
    ModuleBuilder, NativeBundle, NativeModule, Result, RuntimeLimits,
    error::EmbeddingError,
    module::{self, DtoAuthorization},
    program::Limits,
};
#[cfg(feature = "source")]
use crate::{
    declaration_export::{self, ModuleDecl},
    module::HostContract,
};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{self, CompactProviders, ConversionLimits},
    native::provider::{AsyncSpawner, BoxFuture, ProviderIndex},
};
#[cfg(feature = "std-io")]
use kagari_stdlib::io;
#[cfg(feature = "std-log")]
use kagari_stdlib::log;
#[cfg(feature = "std-modules")]
use kagari_stdlib::{
    portable::{self, InstallationOptions},
    selection::{Selection, StdModule},
};
#[cfg(feature = "source")]
use kagari_types::arithmetic::OverflowPolicy;
#[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
use std::net::SocketAddr;
#[cfg(feature = "source")]
use std::path::Path;
#[cfg(feature = "std-io")]
use std::result::Result as RustResult;
use std::sync::Arc;

/// Immutable installation. Clones share the exact provider identities.
#[derive(Clone)]
pub struct Engine(pub(crate) Arc<Installation>);

pub(crate) struct Installation {
    pub(crate) engine: compact::Engine,
    pub(crate) limits: Limits,
    #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
    pub(crate) debug_server: Option<SocketAddr>,
    #[cfg(feature = "source")]
    pub(super) providers: Arc<SourceProviders>,
    #[cfg(feature = "source")]
    pub(super) overflow: OverflowPolicy,
    #[cfg(feature = "source")]
    pub(super) cache: Policy,
    #[cfg(feature = "source")]
    registered_modules: Option<HostContract>,
}

/// Configure one engine. Core and Alloc are always present.
#[derive(Default)]
#[must_use]
pub struct EngineBuilder {
    modules: Vec<NativeModule>,
    dtos: Vec<DtoAuthorization>,
    async_spawner: Option<AsyncSpawner>,
    limits: Limits,
    #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
    debug_server: Option<SocketAddr>,
    #[cfg(feature = "source")]
    overflow: OverflowPolicy,
    #[cfg(feature = "source")]
    cache: Policy,
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    jit: Option<JitMode>,
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    require_jit_entry: bool,
    require_patch_support: bool,
    #[cfg(feature = "std-modules")]
    selection: Selection,
    #[cfg(feature = "std-modules")]
    options: InstallationOptions,
}

impl Engine {
    /// Fingerprint the script-visible contracts of explicitly registered modules.
    ///
    /// Returns `None` without custom modules. The digest excludes Core, Std,
    /// script DTO authorizations, callback bodies and captured state. Compare
    /// within one SDK build only. A match does not authorize an installation
    /// or establish that a live program can reload.
    #[cfg(feature = "source")]
    pub fn registered_modules_fingerprint(&self) -> Option<[u8; 32]> {
        self.host_contract().map(HostContract::fingerprint)
    }

    /// Return the declaration contract for explicitly registered modules.
    /// A compiler can import this without access to callback bodies or host state.
    #[cfg(feature = "source")]
    pub fn host_contract(&self) -> Option<&HostContract> {
        self.0.registered_modules.as_ref()
    }

    /// Publish custom Host declarations and a sibling `std-profile.toml` for the editor.
    /// The profile records installed groups. Built-in source is supplied by the analyzer.
    /// Use a dedicated directory. A custom name prefixes the profile filename.
    /// Returns an error for invalid documents, a conflicting profile or an I/O failure.
    #[cfg(feature = "source")]
    pub fn export_declarations(&self, dir: impl AsRef<Path>) -> Result<()> {
        let evidence = self
            .0
            .providers
            .host_declarations(&CancellationToken::default())?;
        let declarations = self
            .0
            .providers
            .declarations()
            .map(|file| {
                let owner = file.module_identity();
                let mut text = evidence
                    .get(owner)
                    .map(|record| record.header())
                    .unwrap_or_default();
                text.push_str(file.text());
                ModuleDecl::from_source(owner.clone(), text)
                    .map_err(|error| Error::Configuration(error.to_string()))
            })
            .collect::<Result<Vec<_>>>()?;
        #[cfg(feature = "std-modules")]
        let groups: Vec<_> = self
            .0
            .providers
            .library_defaults()
            .selection
            .iter()
            .map(StdModule::name)
            .collect();
        #[cfg(not(feature = "std-modules"))]
        let groups = [];
        declaration_export::publish(&declarations, dir.as_ref(), Some(&groups))
            .map_err(|error| Error::Declaration(Box::new(error)))
    }

    /// Begin a fresh installation with no optional providers selected.
    pub fn builder() -> EngineBuilder {
        EngineBuilder::default()
    }
}

impl EngineBuilder {
    /// Configure one module locally. Resolve cross-module references at build.
    pub fn module(
        self,
        path: impl Into<String>,
        configure: impl FnOnce(&mut ModuleBuilder) -> Result<()>,
    ) -> Result<Self> {
        let mut module = NativeModule::builder(path);
        module.extend(configure)?;
        self.add_module(module.build()?)
    }

    /// Queue a locally checked module for installation.
    pub fn add_module(self, module: NativeModule) -> Result<Self> {
        self.add_modules([module])
    }

    /// Queue modules without imposing dependency order on callers.
    pub fn add_modules(mut self, modules: impl IntoIterator<Item = NativeModule>) -> Result<Self> {
        self.modules.extend(modules);
        Ok(self)
    }

    /// Expand a host bundle without giving it access to other engine policies.
    pub fn add_bundle(self, bundle: impl NativeBundle) -> Result<Self> {
        self.add_modules(bundle.modules()?)
    }

    /// Authorize a Rust codec for an independently declared script type.
    pub fn authorize_dto<T: compact::DtoDefinition>(mut self) -> Result<Self> {
        self.dtos.push(module::authorize_dto::<T>()?);
        Ok(self)
    }

    /// Select the host executor for callbacks registered with [`ModuleBuilder::async_func`].
    /// The spawner receives owned work when a script first drives the Future.
    /// Manual completion callbacks do not require an executor.
    pub fn with_async_spawner(mut self, spawn: impl Fn(BoxFuture) + Send + Sync + 'static) -> Self {
        self.async_spawner = Some(Arc::new(spawn));
        self
    }

    /// Prepare source and artifacts for debugging. Only `Program::debug_actor`
    /// binds this address (loopback only); `Program::debug_target` needs no socket.
    /// Source launches bypass serialized deliveries to retain compiler edit rights.
    /// Both debug constructors select Listening before the first frame. This
    /// disables JIT and ARM64 fast segments for that actor even before attach.
    /// Ordinary actors are unaffected. Never enable debugging on an active stack.
    #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
    pub fn with_debug_server(mut self, addr: SocketAddr) -> Self {
        self.debug_server = Some(addr);
        self
    }

    /// Set default execution quotas for new actors.
    pub fn with_runtime_limits(mut self, limits: RuntimeLimits) -> Self {
        self.limits.runtime = limits;
        self
    }

    /// Limit each owned value conversion independently of execution quotas.
    pub fn with_conversion_limits(mut self, limits: ConversionLimits) -> Self {
        self.limits.conversion = limits;
        self
    }

    /// Select overflow checks for source compilation and export (default on).
    /// Disabling them wraps ordinary integer addition, subtraction,
    /// multiplication and signed negation. Loaded artifacts keep their own policy.
    #[cfg(feature = "source")]
    pub fn with_overflow_checks(mut self, enabled: bool) -> Self {
        self.overflow = OverflowPolicy::from_checks(enabled);
        self
    }

    /// Enable package compilation reuse in the workspace's `target/kagari`.
    /// Disabled by default. The last cache setting wins. Use a directory
    /// private to trusted writers. Compiler records can include source text.
    #[cfg(feature = "source")]
    pub fn with_compile_cache(mut self) -> Self {
        self.cache = Policy::Workspace;
        self
    }

    /// Enable package compilation reuse in a host-selected private directory.
    /// Resolve a relative path when building this engine. The directory is the
    /// store root itself. No disk cache is opened until package compilation.
    #[cfg(feature = "source")]
    pub fn with_compile_cache_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.cache = Policy::Directory(dir.as_ref().to_owned());
        self
    }

    /// Reject execution-only programs at installation time.
    pub fn require_patch_support(mut self) -> Self {
        self.require_patch_support = true;
        self
    }

    /// Select JIT preparation for source and loaded artifacts. Defaults to the VM.
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    pub fn with_jit(mut self, mode: JitMode) -> Self {
        self.jit = Some(mode);
        self
    }

    /// Require native code for the ordinary entry and its replacements.
    /// Building fails unless [`JitMode::Eager`] is selected, in either order.
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    pub fn require_jit_entry(mut self) -> Self {
        self.require_jit_entry = true;
        self
    }

    /// Select all six Std groups.
    #[cfg(feature = "stdlib")]
    pub fn with_stdlib(mut self) -> Self {
        self.selection.extend(Selection::standard().iter());
        self
    }

    /// Add the selected groups and their transitive dependencies.
    #[cfg(feature = "std-modules")]
    pub fn with_std_modules(mut self, modules: impl IntoIterator<Item = StdModule>) -> Self {
        self.selection.extend(modules);
        self
    }

    /// Select structured logging and attach its sole event sink.
    #[cfg(feature = "std-log")]
    pub fn with_log_sink(mut self, sink: impl log::Sink + 'static) -> Self {
        self.selection.extend([StdModule::Log]);
        self.options.log = Some(Arc::new(sink));
        self
    }

    /// Redirect print and println to a shared sink. Select I/O separately.
    #[cfg(feature = "std-io")]
    pub fn with_output(
        mut self,
        sink: impl Fn(&str, &'static str) -> RustResult<(), compact::HostError> + Send + Sync + 'static,
    ) -> Self {
        self.options.output = Some(io::bindings(sink));
        self
    }

    /// Set the selected JSON adapter's byte limits.
    #[cfg(feature = "std-json")]
    pub fn with_json_limits(mut self, limits: portable::JsonLimits) -> Self {
        self.options.json = limits;
        self
    }

    /// Validate the configuration and seal all providers together.
    pub fn build(self) -> Result<Engine> {
        self.build_with_cancel(&CancellationToken::default())
    }

    /// Check for cancellation during installation and backend initialization.
    pub fn build_with_cancel(self, cancel: &CancellationToken) -> Result<Engine> {
        cancel.check()?;
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        JitMode::validate(self.jit, self.require_jit_entry)
            .map_err(|error| Error::Configuration(error.to_string()))?;
        #[cfg(feature = "std-io")]
        if self.options.output.is_some() && !self.selection.contains(StdModule::Io) {
            return Err(Error::Configuration(
                "an output sink requires Std I/O".into(),
            ));
        }
        // A source-capable engine needs the checked anchors. Let installation
        // reuse that admission instead of opening each provider twice.
        #[cfg(feature = "source")]
        let source_providers = {
            #[cfg(feature = "std-modules")]
            if !self.selection.is_empty() {
                SourceProviders::load_selected(self.selection, cancel)
            } else {
                SourceProviders::load_core(cancel)
            }
            #[cfg(not(feature = "std-modules"))]
            SourceProviders::load_core(cancel)
        }?;
        #[cfg(feature = "std-modules")]
        let providers = if self.selection.is_empty() {
            CompactProviders::core(cancel)
        } else {
            portable::install(self.selection, self.options, cancel)
        };
        #[cfg(not(feature = "std-modules"))]
        let providers = CompactProviders::core(cancel);
        let mut index = ProviderIndex::default();
        if let Some(spawner) = self.async_spawner {
            index.set_async_spawner(spawner);
        }
        #[cfg(feature = "std-collections")]
        if self.selection.contains(StdModule::Collections) {
            let (path, target) = module::map_target();
            index.register_collection(path, target);
        }
        let installed = module::install(
            index,
            providers.map_err(|error| EmbeddingError::Registration { error })?,
            self.modules,
            self.dtos,
            cancel,
        )?;
        let engine = if self.require_patch_support {
            installed.engine.require_patch_support()
        } else {
            installed.engine
        };
        #[cfg(feature = "source")]
        let (providers, registered_modules) = if let Some(source) = installed.source {
            (
                source_providers.install(
                    source.snapshot,
                    source.evidence,
                    source.demands,
                    source.contract.as_ref(),
                    cancel,
                )?,
                source.contract,
            )
        } else {
            (source_providers, None)
        };
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        let engine = if let Some(mode) = self.jit {
            let engine = super::with_jit(engine, mode)?;
            if self.require_jit_entry {
                engine.require_jit_entry()
            } else {
                engine
            }
        } else {
            engine
        };
        cancel.check()?;
        Ok(Engine(Arc::new(Installation {
            engine,
            limits: self.limits,
            #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
            debug_server: self.debug_server,
            #[cfg(feature = "source")]
            providers,
            #[cfg(feature = "source")]
            overflow: self.overflow,
            #[cfg(feature = "source")]
            cache: self.cache.resolve()?,
            #[cfg(feature = "source")]
            registered_modules,
        })))
    }
}
