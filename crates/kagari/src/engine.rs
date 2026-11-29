//! Engine configuration and sealed registration state.
pub mod builder;
#[cfg(feature = "source")]
mod declarations;
#[cfg(feature = "source")]
pub mod packages;
#[cfg(feature = "source")]
mod pins;
#[cfg(feature = "source")]
pub mod source;
#[cfg(feature = "source")]
pub mod source_bindings;
#[cfg(feature = "source")]
mod source_providers;
#[cfg(feature = "source")]
use crate::engine::pins::InstallationPins;
use crate::{
    context::ExecutionContext, engine::builder::KagariEngineBuilder, error::EmbeddingError,
    runtime::Runtime,
};
#[cfg(feature = "source")]
use kagari_hir::analysis::AnalysisDatabase;
use kagari_runtime::{
    RuntimeConfig,
    native::{binding::NativeResult, installation::NativeInstallation, module::NativeModule},
};
#[cfg(feature = "source")]
use kagari_source::source_database::SourceDatabase;
#[cfg(feature = "source")]
use std::{cell::RefCell, sync::Arc};

#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    pub default_runtime: RuntimeConfig,
}

#[derive(Debug)]
pub struct KagariEngine {
    config: EngineConfig,
    installation: NativeInstallation,
    #[cfg(feature = "source")]
    native_analysis: AnalysisDatabase,
    #[cfg(feature = "source")]
    pins: Arc<InstallationPins>,
    #[cfg(feature = "source")]
    sources: RefCell<SourceDatabase>,
    #[cfg(feature = "source")]
    analysis: RefCell<AnalysisDatabase>,
}

impl KagariEngine {
    /// Construct an empty registration transaction; providers are installed explicitly.
    pub fn builder() -> NativeResult<KagariEngineBuilder> {
        KagariEngineBuilder::empty()
    }

    /// Construct an engine without Native providers or an implicit standard library.
    pub fn new(config: EngineConfig) -> Self {
        let mut builder = Self::builder().expect("empty registration");
        builder.config(config);
        builder.build().expect("empty native module installation")
    }

    /// Construct with exactly the supplied Native modules, checked as one batch.
    pub fn with_native_modules(
        config: EngineConfig,
        modules: Vec<NativeModule>,
    ) -> Result<Self, EmbeddingError> {
        let mut builder =
            Self::builder().map_err(|error| EmbeddingError::Registration { error })?;
        builder.config(config);
        builder
            .install_all(modules)
            .map_err(|error| EmbeddingError::Registration { error })?;
        builder.build()
    }

    fn from_builder(builder: KagariEngineBuilder) -> Result<Self, EmbeddingError> {
        #[cfg(feature = "source")]
        let sources = match &builder.source_root {
            Some(root) => SourceDatabase::new(root)?,
            None => SourceDatabase::default(),
        };
        #[cfg(feature = "source")]
        let analysis = if builder.modules.is_empty() && builder.imports.modules.is_empty() {
            AnalysisDatabase::new(sources.root())?
        } else if builder.source_providers.is_some() {
            return Err(EmbeddingError::Source {
                message: "source providers do not accept module import overrides".into(),
            });
        } else {
            declarations::prepare(&builder, sources.root())?
        };
        Ok(Self {
            config: builder.config,
            installation: builder.installation,
            #[cfg(feature = "source")]
            native_analysis: analysis.clone(),
            #[cfg(feature = "source")]
            pins: Arc::new(InstallationPins::with_source_providers(
                &builder.modules,
                builder.source_providers,
            )?),
            #[cfg(feature = "source")]
            sources: RefCell::new(sources),
            #[cfg(feature = "source")]
            analysis: RefCell::new(analysis),
        })
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Start an independent source session with the same sealed native providers.
    ///
    /// Reuses only the native-only baseline checked at engine construction. User
    /// sources and query-setting changes are not inherited. The captured source
    /// root is retained without consulting the current working directory.
    /// Native callbacks retain their original captures; create a new builder when
    /// those captures or provider declarations must differ.
    pub fn new_session(&self, config: EngineConfig) -> Self {
        Self {
            config,
            installation: self.installation.clone(),
            #[cfg(feature = "source")]
            native_analysis: self.native_analysis.clone(),
            #[cfg(feature = "source")]
            pins: self.pins.clone(),
            #[cfg(feature = "source")]
            sources: RefCell::new(
                SourceDatabase::new(self.sources.borrow().root()).expect("captured source root"),
            ),
            #[cfg(feature = "source")]
            analysis: RefCell::new(self.native_analysis.clone()),
        }
    }

    /// Native contracts and callbacks that a separate source-free runtime can install.
    pub fn native_installation(&self) -> &NativeInstallation {
        &self.installation
    }

    pub fn runtime(&self, context: ExecutionContext) -> Runtime {
        let runtime = self
            .installation
            .runtime(self.config.default_runtime.clone());
        let mut runtime = runtime;
        runtime.set_default_context(context);
        runtime
    }
}

impl Default for KagariEngine {
    fn default() -> Self {
        Self::new(EngineConfig::default())
    }
}

#[cfg(test)]
mod tests;
