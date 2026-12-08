//! Reusable registration preparation, independent of any script runtime.

pub mod source;

#[cfg(any(test, feature = "legacy-test-support"))]
use crate::{
    Runtime, RuntimeConfig,
    host::HostRegistry,
    native::{
        binding::NativeResult, bundled::installation::builtin as builtin_installation,
        catalog::DeclarationCatalog, module::NativeModule,
    },
};
#[cfg(any(test, feature = "legacy-test-support"))]
use crate::{host::installation::PreparedHostTypes, native::registry::NativeRegistry};
use kagari_exec::declarations::executable::ExecutableModule;
use std::sync::Arc;

/// A closed native module set checked by the transactional installer.
///
/// Clones share registration records and Rust callbacks, including any state those
/// callbacks explicitly capture. They do not share script heaps, loaded modules,
/// host registries, borrow state or execution sessions. Prepare a separate set when
/// application callbacks must own different captured state.
/// Checked host type/path maps retain exact declaration keys and are
/// copied into each runtime; runtime creation does not repeat their preparation.
#[derive(Debug, Clone)]
pub struct NativeInstallation {
    #[cfg(any(test, feature = "legacy-test-support"))]
    prepared: Arc<PreparedInstallation>,
    executable_modules: Arc<[ExecutableModule]>,
}

#[cfg(any(test, feature = "legacy-test-support"))]
#[derive(Debug)]
struct PreparedInstallation {
    registry: NativeRegistry,
    host_types: PreparedHostTypes,
}

impl NativeInstallation {
    /// Validate the entire registration closure before publishing reusable records.
    #[cfg(any(test, feature = "legacy-test-support"))]
    #[doc(hidden)]
    pub fn prepare(modules: &[NativeModule]) -> NativeResult<Self> {
        if modules.is_empty() {
            return Ok(builtin_installation()?.clone());
        }
        let mut registry = Self::builtin_registry()?;
        NativeModule::install_batch(modules, &mut registry)?;
        let host_types = HostRegistry::new(None).prepare_native_registration(&registry)?;
        Ok(Self {
            prepared: Arc::new(PreparedInstallation {
                registry,
                host_types,
            }),
            executable_modules: Arc::default(),
        })
    }

    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(crate) fn builtin_registry() -> NativeResult<NativeRegistry> {
        Ok(builtin_installation()?.prepared.registry.clone())
    }

    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(crate) fn source_catalog(&self) -> &DeclarationCatalog {
        self.prepared
            .registry
            .source_validation
            .as_ref()
            .expect("checked built-in catalog")
    }

    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(crate) fn without_provider_evidence(mut self) -> Self {
        self.executable_modules = Arc::default();
        self
    }

    /// Callback-free evidence for the supplied checked source providers, sorted by module identity.
    /// Core evidence comes from the built-in image; structured Native modules supply their own.
    pub fn executable_modules(&self) -> &Arc<[ExecutableModule]> {
        &self.executable_modules
    }

    /// Create an independent runtime. Later registrations affect only that runtime;
    /// loading still validates each program against its installed contracts.
    #[cfg(any(test, feature = "legacy-test-support"))]
    #[doc(hidden)]
    pub fn runtime(&self, config: RuntimeConfig) -> Runtime {
        Runtime::with_native_registry(
            config,
            self.prepared.registry.clone(),
            Some(&self.prepared.host_types),
        )
    }
}
