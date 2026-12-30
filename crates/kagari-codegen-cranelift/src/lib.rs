//! Host-native compilation of checked executable facts. Execution belongs to the runtime.
#[cfg(feature = "jit-dump")]
pub mod dump;
mod jit;
mod object;

#[cfg(test)]
mod tests;

use cranelift_codegen::{
    isa::{Builder as IsaBuilder, TargetIsa},
    settings::{self, Configurable, Flags},
};
use cranelift_native::builder_with_options;
use kagari_codegen::{
    BackendConfiguration,
    diagnostic::{BackendCompileError, BackendDiagnostic, BackendDiagnosticKind},
};
use kagari_exec::abi::native::{BackendId, BackendTarget};
use std::{fmt, sync::Arc};

pub struct CraneliftBackend {
    isa: Arc<dyn TargetIsa>,
    configuration: BackendConfiguration,
    optimize_jit: bool,
}

impl fmt::Debug for CraneliftBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CraneliftBackend")
            .field("configuration", &self.configuration)
            .finish_non_exhaustive()
    }
}

impl CraneliftBackend {
    /// Complete host or baseline-object code generation configuration.
    pub fn configuration(&self) -> BackendConfiguration {
        self.configuration.clone()
    }

    pub fn for_host() -> Result<Self, CraneliftBackendError> {
        Self::from_isa(host_isa(true)?)
    }

    /// Skip optional Kagari SSA rewrites and the Compact Cranelift e-graph.
    #[cfg(feature = "jit-unoptimized")]
    pub fn for_host_unoptimized() -> Result<Self, CraneliftBackendError> {
        let mut backend = Self::for_host()?;
        backend.optimize_jit = false;
        backend
            .configuration
            .options
            .push(("compact-optimize".into(), "false".into()));
        Ok(backend)
    }

    /// Baseline x86_64 Windows MSVC code, independent of build-host CPU extensions.
    pub fn for_aot() -> Result<Self, CraneliftBackendError> {
        if !cfg!(all(
            target_arch = "x86_64",
            target_os = "windows",
            target_env = "msvc"
        )) {
            return Err(CraneliftBackendError {
                message: "AOT currently requires x86_64 Windows MSVC".into(),
            });
        }
        let isa = host_isa(false)?;
        if isa
            .isa_flags()
            .iter()
            .any(|flag| flag.as_bool() != Some(false))
        {
            return Err(CraneliftBackendError {
                message: "unexpected non-baseline x64 ISA defaults".into(),
            });
        }
        let mut backend = Self::from_isa(with_inline_stack_probes(isa.as_ref())?)?;
        backend.configuration.options.push((
            "isa-settings".into(),
            backend.configuration.target.features.join(","),
        ));
        backend.configuration.target.features = vec!["sse2".into()];
        Ok(backend)
    }

    fn from_isa(isa: Arc<dyn TargetIsa>) -> Result<Self, CraneliftBackendError> {
        let mut features = isa
            .isa_flags()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        features.sort();
        let configuration = BackendConfiguration {
            backend: BackendId::new("cranelift"),
            target: BackendTarget {
                triple: isa.triple().to_string(),
                pointer_width: isa.pointer_bytes() * 8,
                features,
            },
            options: vec![
                (
                    "cranelift-version".into(),
                    cranelift_codegen::VERSION.into(),
                ),
                ("settings".into(), isa.flags().to_string()),
            ],
        };
        Ok(Self {
            isa,
            configuration,
            optimize_jit: true,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct CraneliftBackendError {
    message: String,
}

impl CraneliftBackendError {
    pub fn message(&self) -> &str {
        &self.message
    }
}

fn host_isa(jit: bool) -> Result<Arc<dyn TargetIsa>, CraneliftBackendError> {
    let mut flags = settings::builder();
    // JITModule permits PIC only on x86_64. This factory selects the build host;
    // the current Windows x86_64 AOT subset also retains its required PIC setting.
    let pic = if cfg!(target_arch = "x86_64") {
        "true"
    } else {
        "false"
    };
    // Keep per-pass diagnostics for debug builds and the offline producer.
    // Release JIT checks the completed CLIF at the shared definition boundary.
    let diagnostics = if jit && !cfg!(debug_assertions) {
        "false"
    } else {
        "true"
    };
    for (name, value) in [
        ("use_colocated_libcalls", "false"),
        ("is_pic", pic),
        (
            "preserve_frame_pointers",
            if jit { "true" } else { "false" },
        ),
        ("enable_verifier", diagnostics),
    ] {
        flags
            .set(name, value)
            .map_err(|error| CraneliftBackendError {
                message: error.to_string(),
            })?;
    }
    builder_with_options(jit)
        .map_err(|error| CraneliftBackendError {
            message: error.to_string(),
        })?
        .finish(Flags::new(flags))
        .map_err(|error| CraneliftBackendError {
            message: error.to_string(),
        })
}

fn with_inline_stack_probes(
    isa: &dyn TargetIsa,
) -> Result<Arc<dyn TargetIsa>, CraneliftBackendError> {
    // Windows grows the stack through its guard page. Neither backend needs an
    // external probe symbol; Runtime still admits the frame before entry.
    let mut settings = settings::builder();
    let error = |message| CraneliftBackendError { message };
    for flag in isa.flags().iter() {
        settings
            .set(flag.name, &flag.value_string())
            .map_err(|e| error(format!("copy Compact native setting: {e}")))?;
    }
    settings
        .enable("enable_probestack")
        .map_err(|e| error(format!("enable Compact native stack probes: {e}")))?;
    settings
        .set("probestack_strategy", "inline")
        .map_err(|e| error(format!("set Compact native probe strategy: {e}")))?;
    IsaBuilder::from_target_isa(isa)
        .finish(Flags::new(settings))
        .map_err(|e| error(format!("configure Compact native ISA: {e}")))
}

fn internal_error(message: impl Into<String>) -> BackendCompileError {
    BackendCompileError {
        diagnostics: vec![BackendDiagnostic {
            kind: BackendDiagnosticKind::InternalError,
            message: message.into(),
        }],
    }
}
