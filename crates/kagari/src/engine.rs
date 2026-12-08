//! Engine configuration and sealed registration state.
#[cfg(test)]
mod builder;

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
#[cfg(all(test, feature = "source"))]
use crate::engine::source::SourceSession;
use crate::error::EmbeddingError;
#[cfg(test)]
use crate::{context::ExecutionContext, engine::builder::KagariEngineBuilder, runtime::Runtime};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{CompactProviders, Engine};
#[cfg(test)]
use kagari_runtime::{
    RuntimeConfig,
    native::{binding::NativeResult, installation::NativeInstallation},
};

/// Install the trusted embedded Core and Alloc providers without source support.
pub fn core_engine(cancel: &CancellationToken) -> Result<Engine, EmbeddingError> {
    CompactProviders::core(cancel)
        .map(CompactProviders::into_engine)
        .map_err(|error| {
            if cancel.check().is_err() {
                EmbeddingError::Cancelled
            } else {
                EmbeddingError::Registration { error }
            }
        })
}

#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub struct EngineConfig {
    pub default_runtime: RuntimeConfig,
}

#[cfg(test)]
#[derive(Debug)]
pub struct KagariEngine {
    config: EngineConfig,
    installation: NativeInstallation,
    #[cfg(feature = "source")]
    source: SourceSession,
}

#[cfg(test)]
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

#[cfg(test)]
impl Default for KagariEngine {
    fn default() -> Self {
        Self::new(EngineConfig::default())
    }
}

#[cfg(test)]
mod tests;
