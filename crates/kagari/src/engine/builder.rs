//! Per-engine provider selection and actor defaults.
#[cfg(feature = "source")]
use super::source_providers::SourceProviders;
#[cfg(any(feature = "source", feature = "std-io"))]
use crate::Error;
#[cfg(feature = "source")]
use crate::declaration_export::{self, ModuleDecl};
use crate::{
    ModuleBuilder, NativeBundle, NativeModule, Program, Result, RuntimeLimits,
    error::EmbeddingError,
    module::{self, DtoAuthorization},
    program::Limits,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::{self, CompactProviders, ConversionLimits};
#[cfg(feature = "std-io")]
use kagari_stdlib::io;
#[cfg(feature = "std-modules")]
use kagari_stdlib::{
    portable::{self, InstallationOptions},
    selection::{Selection, StdModule},
};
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
    #[cfg(feature = "source")]
    pub(super) providers: Arc<SourceProviders>,
}

/// Configure one engine. Core and Alloc are always present.
#[derive(Default)]
#[must_use]
pub struct EngineBuilder {
    modules: Vec<NativeModule>,
    dtos: Vec<DtoAuthorization>,
    limits: Limits,
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    jit: bool,
    #[cfg(feature = "std-modules")]
    selection: Selection,
    #[cfg(feature = "std-modules")]
    options: InstallationOptions,
}

impl Engine {
    /// Publish selected Std and authored Rust provider documents for source tooling.
    #[cfg(feature = "source")]
    pub fn export_declarations(&self, dir: impl AsRef<Path>) -> Result<()> {
        let declarations = self
            .0
            .providers
            .declarations()
            .map(|file| {
                ModuleDecl::from_source(file.module_identity().clone(), file.text())
                    .map_err(|error| Error::Configuration(error.to_string()))
            })
            .collect::<Result<Vec<_>>>()?;
        declaration_export::export_declarations(&declarations, dir)
            .map_err(|error| Error::Declaration(Box::new(error)))
    }

    /// Begin a fresh installation with no optional providers selected.
    pub fn builder() -> EngineBuilder {
        EngineBuilder::default()
    }

    /// Verify and link a KBC artifact without retaining source attachments.
    pub fn load_bytes(&self, bytes: &[u8]) -> Result<Program> {
        self.load_bytes_with_cancel(bytes, &CancellationToken::default())
    }

    /// Use the same token for decoding, verification and linking.
    pub fn load_bytes_with_cancel(
        &self,
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<Program> {
        let (verified, _) = CompactArtifact::from_bytes(bytes, cancel)?.into_parts();
        let inner = self.0.engine.link(verified, cancel)?;
        Ok(Program {
            inner,
            limits: self.0.limits,
            #[cfg(feature = "source")]
            replay: None,
        })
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

    /// Enable native execution for eligible synchronous bodies.
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    pub fn with_jit(mut self) -> Self {
        self.jit = true;
        self
    }

    /// Select all six Std groups.
    #[cfg(feature = "stdlib")]
    pub fn with_stdlib(mut self) -> Self {
        self.selection = Selection::all();
        self
    }

    /// Add the selected groups and their transitive dependencies.
    #[cfg(feature = "std-modules")]
    pub fn with_std_modules(mut self, modules: impl IntoIterator<Item = StdModule>) -> Self {
        self.selection.extend(modules);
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
        #[cfg(feature = "std-io")]
        if self.options.output.is_some() && !self.selection.contains(StdModule::Io) {
            return Err(Error::Configuration(
                "an output sink requires Std I/O".into(),
            ));
        }
        #[cfg(feature = "std-modules")]
        let providers = if self.selection.is_empty() {
            CompactProviders::core(cancel)
        } else {
            portable::install(self.selection, self.options, cancel)
        };
        #[cfg(not(feature = "std-modules"))]
        let providers = CompactProviders::core(cancel);
        let installed = module::install(
            providers.map_err(|error| EmbeddingError::Registration { error })?,
            self.modules,
            self.dtos,
            cancel,
        )?;
        let engine = installed.engine;
        #[cfg(feature = "source")]
        let providers = {
            #[cfg(feature = "std-modules")]
            if !self.selection.is_empty() {
                SourceProviders::load_selected(self.selection, cancel)
            } else {
                SourceProviders::load_core(cancel)
            }
            #[cfg(not(feature = "std-modules"))]
            SourceProviders::load_core(cancel)
        }?;
        #[cfg(feature = "source")]
        let providers = if let Some((snapshot, evidence)) = installed.source {
            providers.install(snapshot, evidence, cancel)?
        } else {
            providers
        };
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        let engine = if self.jit {
            super::with_jit(engine)?
        } else {
            engine
        };
        cancel.check()?;
        Ok(Engine(Arc::new(Installation {
            engine,
            limits: self.limits,
            #[cfg(feature = "source")]
            providers,
        })))
    }
}
