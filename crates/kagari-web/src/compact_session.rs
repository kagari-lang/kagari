//! The Compact browser route. Construction only accepts trusted Core/Std pairs.
mod result;
#[cfg(test)]
mod tests;

use crate::{
    ARTIFACT_BYTES, MAX_SLICE,
    output::{self, Output},
    protocol::{Response, WebError},
};
#[cfg(feature = "source")]
use crate::{SOURCE_BYTES, diagnostics};
#[cfg(feature = "source")]
use kagari::engine::source::{
    SourceSession,
    compact::{prepare, staged_standard},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    artifact::{CompactArtifact, CompactArtifactError},
    verify::VerifiedCompactProgram,
};
use kagari_runtime::compact::{DriveStatus, Engine, EntryTask, LinkError, Runtime};
#[cfg(feature = "source")]
use kagari_source::source::SourceFile;
#[cfg(not(feature = "source"))]
use kagari_stdlib::portable::compact_installation;
use std::{
    fmt::Display,
    sync::{Arc, Mutex},
};

pub(super) struct Session {
    engine: Engine,
    #[cfg(feature = "source")]
    source: SourceSession,
    // Drop the task (which requests cancellation) before destroying its actor.
    active: Option<EntryTask>,
    runtime: Option<Runtime>,
    output: Arc<Mutex<Output>>,
}

impl Session {
    pub(super) fn from_images(
        core: (&[u8], &str),
        standard: (&[u8], &str),
    ) -> Result<Self, String> {
        let output = Arc::new(Mutex::new(Output::default()));
        let bindings = output::bindings(Arc::clone(&output));
        let cancel = CancellationToken::default();
        #[cfg(feature = "source")]
        let (source, engine) =
            staged_standard(core, standard, bindings, Some("/kagari-browser"), &cancel)
                .map_err(|error| Response::error(WebError::sdk(&error)).json())?;
        #[cfg(not(feature = "source"))]
        let engine = compact_installation(core, standard, Some(bindings), &cancel)
            .map_err(|error| Response::error(WebError::runtime(&error)).json())?
            .into_engine();
        Ok(Self {
            engine,
            #[cfg(feature = "source")]
            source,
            active: None,
            runtime: None,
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
        let session = self.source.new_session();
        let product = session
            .compile_source(SourceFile::new("memory://main.kgr", source))
            .and_then(|checked| prepare(&checked, &Default::default()));
        match product {
            Ok(product) => self.load(product, |error| WebError::new("WEB_PROGRAM_LINK", error)),
            Err(error) => self.respond(diagnostics::source_error(&error, &session)),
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
        let response = match runtime.start_entry(&CancellationToken::default()) {
            Ok(task) => {
                self.active = Some(task);
                Response::new("runnable")
            }
            Err(error) => Response::error(WebError::execution(&error)),
        };
        self.respond(response)
    }

    pub(super) fn drive(&mut self, slice: u32) -> String {
        if slice == 0 || slice > MAX_SLICE {
            return self.reject("WEB_SLICE_LIMIT", "slice must be in 1..=100000");
        }
        let Some(task) = &self.active else {
            return self.reject("WEB_NO_RUN", "start a run first");
        };
        let runtime = self.runtime.as_mut().expect("active entry owns an actor");
        let status = runtime.drive_bounded(slice as usize);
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
        let response = match self.engine.link(product, &CancellationToken::default()) {
            Ok(program) => {
                self.runtime = Some(program.runtime(Default::default()));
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
