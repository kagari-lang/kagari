//! Engine configuration and sealed registration state.
pub mod builder;

#[cfg(feature = "source")]
pub mod packages;

#[cfg(feature = "source")]
#[doc(hidden)]
pub mod bundled_image;
#[cfg(feature = "source")]
pub mod source;
#[cfg(feature = "source")]
pub mod source_bindings;
#[cfg(feature = "source")]
mod source_providers;
#[cfg(feature = "source")]
use crate::engine::source_providers::SourceProviders;
use crate::{
    context::ExecutionContext, engine::builder::KagariEngineBuilder, error::EmbeddingError,
    runtime::Runtime,
};
use kagari_runtime::{
    RuntimeConfig,
    native::{binding::NativeResult, installation::NativeInstallation},
};
#[cfg(feature = "source")]
use kagari_sema::analysis::AnalysisDatabase;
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
    source_providers: Option<Arc<SourceProviders>>,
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

    fn from_builder(builder: KagariEngineBuilder) -> Result<Self, EmbeddingError> {
        #[cfg(feature = "source")]
        let sources = match &builder.source_root {
            Some(root) => SourceDatabase::new(root)?,
            None => SourceDatabase::default(),
        };
        #[cfg(feature = "source")]
        let analysis = AnalysisDatabase::new(sources.root())?;
        Ok(Self {
            config: builder.config,
            installation: builder.installation,
            #[cfg(feature = "source")]
            source_providers: builder.source_providers,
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
    /// Shares the installed providers, but not user sources or query-setting
    /// changes. The captured source
    /// root is retained without consulting the current working directory.
    /// Native callbacks retain their original captures; create a new builder when
    /// those captures or provider declarations must differ.
    pub fn new_session(&self, config: EngineConfig) -> Self {
        #[cfg(feature = "source")]
        let sources =
            SourceDatabase::new(self.sources.borrow().root()).expect("captured source root");
        #[cfg(feature = "source")]
        let analysis = AnalysisDatabase::new(sources.root()).expect("captured source root");
        Self {
            config,
            installation: self.installation.clone(),
            #[cfg(feature = "source")]
            source_providers: self.source_providers.clone(),
            #[cfg(feature = "source")]
            sources: RefCell::new(sources),
            #[cfg(feature = "source")]
            analysis: RefCell::new(analysis),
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
