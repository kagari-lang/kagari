//! A browser actor linked against the bundled Core and Standard providers.
mod result;
#[cfg(test)]
mod tests;

#[cfg(all(
    feature = "wasm-backend",
    target_arch = "wasm32",
    target_os = "unknown"
))]
use crate::wasm::{self, Actor};
use crate::{
    ARTIFACT_BYTES,
    output::{self, Output},
    protocol::{Response, WebError},
};
#[cfg(feature = "source")]
use crate::{SOURCE_BYTES, diagnostics};
#[cfg(feature = "source")]
use kagari::engine::source::{SourceSession, prepare, standard};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{CompactArtifact, CompactArtifactError},
    verify::VerifiedCompactProgram,
};
use kagari_runtime::compact::{DriveStatus, Engine, EntryTask, LinkError, Runtime};
#[cfg(feature = "source")]
use kagari_source::source::SourceFile;
#[cfg(not(feature = "source"))]
use kagari_stdlib::portable;
use std::{
    fmt::Display,
    sync::{Arc, Mutex},
};
#[cfg(all(
    feature = "wasm-backend",
    feature = "cancellation",
    target_arch = "wasm32",
    target_os = "unknown"
))]
use wasm_bindgen::JsValue;

pub(super) struct Session {
    engine: Engine,
    #[cfg(feature = "source")]
    source: SourceSession,
    // Drop the task (which requests cancellation) before destroying its actor.
    active: Option<EntryTask>,
    runtime: Option<Runtime>,
    #[cfg(all(
        feature = "wasm-backend",
        target_arch = "wasm32",
        target_os = "unknown"
    ))]
    wasm: Option<Actor>,
    output: Arc<Mutex<Output>>,
}

impl Session {
    pub(super) fn new() -> Result<Self, String> {
        let output = Arc::new(Mutex::new(Output::default()));
        Self::with_output(output)
    }

    fn with_output(output: Arc<Mutex<Output>>) -> Result<Self, String> {
        let bindings = output::bindings(Arc::clone(&output));
        let cancel = CancellationToken::default();
        #[cfg(feature = "source")]
        let (source, engine) = standard(bindings, Some("/kagari-browser"), &cancel)
            .map_err(|error| Response::error(WebError::sdk(&error)).json())?;
        #[cfg(not(feature = "source"))]
        let engine = portable::installation(
            portable::InstallationOptions {
                output: Some(bindings),
                ..Default::default()
            },
            &cancel,
        )
        .map_err(|error| Response::error(WebError::runtime(&error)).json())?
        .into_engine();
        Ok(Self {
            engine,
            #[cfg(feature = "source")]
            source,
            active: None,
            runtime: None,
            #[cfg(all(
                feature = "wasm-backend",
                target_arch = "wasm32",
                target_os = "unknown"
            ))]
            wasm: None,
            output,
        })
    }

    #[cfg(feature = "source")]
    pub(super) fn compile(&mut self, source: &str) -> String {
        if self.active.is_some() {
            return self.reject(
                "WEB_BUSY",
                "cancel/drive or reset the active run before compiling",
            );
        }
        if source.len() > SOURCE_BYTES {
            return self.reject("WEB_SOURCE_LIMIT", "source exceeds 262144 UTF-8 bytes");
        }
        // Keep source history request-local; the provider installation stays sealed.
        let product = self
            .source
            .new_session()
            .compile_source(SourceFile::new("memory://main.kgr", source))
            .and_then(|checked| prepare(&checked, &Default::default()));
        match product {
            Ok(product) => self.load(product, |error| WebError::new("WEB_PROGRAM_LINK", error)),
            Err(error) => self.respond(diagnostics::source_error(&error)),
        }
    }

    pub(super) fn load_artifact(&mut self, bytes: &[u8]) -> String {
        if self.active.is_some() {
            return self.reject(
                "WEB_BUSY",
                "cancel/drive or reset the active run before loading",
            );
        }
        if bytes.len() > ARTIFACT_BYTES {
            return self.reject("WEB_ARTIFACT_LIMIT", "artifact exceeds 16777216 bytes");
        }
        match CompactArtifact::from_bytes(bytes, &CancellationToken::default()) {
            Ok(artifact) => self.load(artifact.into_parts().0, |error| {
                WebError::new("WEB_ARTIFACT_VALIDATION", error)
            }),
            Err(error @ CompactArtifactError::Codec(_)) => {
                self.reject("WEB_ARTIFACT_DECODE", error)
            }
            Err(error) => self.reject("WEB_ARTIFACT_VALIDATION", error),
        }
    }

    pub(super) fn start(&mut self) -> String {
        if self.active.is_some() {
            return self.reject("WEB_BUSY", "one run is already active");
        }
        let Some(runtime) = &mut self.runtime else {
            return self.reject("WEB_NO_PROGRAM", "compile or load an artifact first");
        };
        #[cfg(all(
            feature = "wasm-backend",
            target_arch = "wasm32",
            target_os = "unknown"
        ))]
        if let Some(actor) = &mut self.wasm {
            actor.sync();
        }
        let response = match runtime.start_entry() {
            Ok(task) => {
                self.active = Some(task);
                Response::new("runnable")
            }
            Err(error) => Response::error(WebError::execution(&error)),
        };
        self.respond(response)
    }

    pub(super) fn drive(&mut self) -> String {
        let Some(task) = &self.active else {
            return self.reject("WEB_NO_RUN", "start a run first");
        };
        let runtime = self.runtime.as_mut().expect("active entry owns an actor");
        #[cfg(all(
            feature = "wasm-backend",
            target_arch = "wasm32",
            target_os = "unknown"
        ))]
        if let Some(actor) = &mut self.wasm {
            actor.sync();
        }
        let status = runtime.drive_ready();
        #[cfg(all(
            feature = "wasm-backend",
            target_arch = "wasm32",
            target_os = "unknown"
        ))]
        if let Some(actor) = &mut self.wasm {
            actor.sync();
        }
        // Actor readiness describes all tasks; it cannot tell us how this entry ended.
        let response = if let Some(outcome) = task.outcome() {
            self.active.take();
            match outcome.result() {
                Ok(value) => match result::owned(&value, runtime) {
                    Ok(result) => Response {
                        result: Some(result),
                        ..Response::new("complete")
                    },
                    Err(error) => Response::error(error),
                },
                Err(error) => Response::error(WebError::execution(error)),
            }
        } else {
            match status {
                Ok(DriveStatus::Runnable) => Response::new("runnable"),
                Ok(DriveStatus::Waiting) => Response::new("waiting"),
                Ok(DriveStatus::Idle) => Response::error(WebError::new(
                    "WEB_ENTRY_OUTCOME",
                    "actor is idle without an entry outcome; reset the session",
                )),
                Err(error) => Response::error(WebError::execution(&error)),
            }
        };
        self.respond(response)
    }

    pub(super) fn cancel(&mut self) {
        if let Some(task) = &self.active {
            task.cancel();
        }
    }

    pub(super) fn reset(&mut self) -> String {
        // Dropping the entry requests cancellation. Dropping the actor retires all
        // work and releases its roots without running queued script during reset.
        self.active = None;
        self.runtime = None;
        #[cfg(all(
            feature = "wasm-backend",
            target_arch = "wasm32",
            target_os = "unknown"
        ))]
        {
            self.wasm = None;
        }
        self.respond(Response::new("idle"))
    }

    pub(super) fn drain_output(&mut self) -> String {
        self.respond(Response::new("output"))
    }

    fn load(
        &mut self,
        product: VerifiedCompactProgram,
        link_error: impl FnOnce(&LinkError) -> WebError,
    ) -> String {
        #[cfg(all(
            feature = "wasm-backend",
            target_arch = "wasm32",
            target_os = "unknown"
        ))]
        let prepared = wasm::prepare(&product);
        let response = match self.engine.link(product, &CancellationToken::default()) {
            Ok(program) => {
                #[cfg(all(
                    feature = "wasm-backend",
                    target_arch = "wasm32",
                    target_os = "unknown"
                ))]
                {
                    let program = program.into_shared();
                    let mut runtime = program.runtime(Default::default());
                    self.wasm = Actor::new(program, &mut runtime, prepared);
                    self.runtime = Some(runtime);
                }
                #[cfg(not(all(
                    feature = "wasm-backend",
                    target_arch = "wasm32",
                    target_os = "unknown"
                )))]
                {
                    self.runtime = Some(program.runtime(Default::default()));
                }
                Response::new("ready")
            }
            Err(error) => Response::error(link_error(&error)),
        };
        self.respond(response)
    }

    fn reject(&self, code: &str, message: impl Display) -> String {
        self.respond(Response::error(WebError::new(code, message)))
    }

    fn respond(&self, response: Response) -> String {
        output::respond(&self.output, response)
    }
}

#[cfg(all(
    feature = "wasm-backend",
    target_arch = "wasm32",
    target_os = "unknown"
))]
impl Session {
    pub(super) fn fork(&self, fixed: bool) -> Result<Self, String> {
        let (runtime, actor) = self
            .wasm
            .as_ref()
            .and_then(|a| a.fork(fixed))
            .ok_or_else(|| self.reject("WEB_NO_PROGRAM", "no actor available"))?;
        let mut fork = Self::with_output(self.output.clone())?;
        fork.runtime = Some(runtime);
        fork.wasm = Some(actor);
        Ok(fork)
    }

    pub(super) fn patch(&mut self, bytes: &[u8], compile: bool) -> String {
        if self.active.is_some() {
            return self.reject("WEB_BUSY", "active actor");
        }
        if bytes.len() > ARTIFACT_BYTES {
            return self.reject("WEB_ARTIFACT_LIMIT", "patch too large");
        }
        let Some(actor) = &mut self.wasm else {
            return self.reject("WEB_NO_PROGRAM", "no actor available");
        };
        match actor.patch(bytes, compile) {
            Ok(()) => self.respond(Response::new("ready")),
            Err(error) => self.reject("WEB_PATCH", error),
        }
    }

    #[cfg(feature = "cancellation")]
    pub(super) fn signal(&mut self, buffer: JsValue) -> bool {
        match (&self.wasm, &mut self.runtime) {
            (Some(actor), Some(runtime)) => actor.signal(runtime, buffer),
            _ => false,
        }
    }

    pub(super) fn wasm_stats(&self) -> Vec<u64> {
        let (compiled, vm) = self
            .runtime
            .as_ref()
            .map(Runtime::wasm_entries)
            .unwrap_or_default();
        vec![
            compiled,
            vm,
            self.wasm.as_ref().map_or(0, |a| a.slots() as u64),
        ]
    }
}
