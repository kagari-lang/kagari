//! Engine configuration and sealed registration state.
pub mod builder;
#[doc(hidden)]
pub mod compact;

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
use crate::engine::source::SourceSession;
use crate::{
    context::ExecutionContext, engine::builder::KagariEngineBuilder, error::EmbeddingError,
    runtime::Runtime,
};
use kagari_runtime::{
    RuntimeConfig,
    native::{binding::NativeResult, installation::NativeInstallation},
};

#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    pub default_runtime: RuntimeConfig,
}

#[derive(Debug)]
pub struct KagariEngine {
    config: EngineConfig,
    installation: NativeInstallation,
    #[cfg(feature = "source")]
    source: SourceSession,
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
        Ok(Self {
            config: builder.config,
            installation: builder.installation,
            #[cfg(feature = "source")]
            source: SourceSession::new(builder.source_root.as_deref(), builder.source_providers)?,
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
        Self {
            config,
            installation: self.installation.clone(),
            #[cfg(feature = "source")]
            source: self.source.new_session(),
        }
    }

    /// The source session owned by this pre-activation SDK engine.
    #[cfg(feature = "source")]
    #[doc(hidden)]
    pub fn source_session(&self) -> &SourceSession {
        &self.source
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
