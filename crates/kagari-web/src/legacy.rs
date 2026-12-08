//! Live v1 route until the atomic CP3 provider-image switch.
use crate::{
    ARTIFACT_BYTES, MAX_SLICE,
    output::{self, Output},
    protocol::{OwnedResult, Response, WebError},
};
#[cfg(feature = "source")]
use crate::{SOURCE_BYTES, diagnostics};

#[cfg(feature = "source")]
use kagari::engine::KagariEngine;
use kagari::{BytecodeArtifact, error::EmbeddingError, program::Program, runtime::Runtime};
use kagari_runtime::execution::owned::DriveResult;
use kagari_runtime::{
    module::{InstalledProgram, entry::ProgramEntry},
    native::installation::NativeInstallation,
    session::owned::OwnedExecution,
};
#[cfg(feature = "source")]
use kagari_source::source::SourceFile;

use std::{
    fmt::Display,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
};
pub(super) struct Session {
    #[cfg(feature = "source")]
    engine: KagariEngine,
    installation: NativeInstallation,
    pub(super) runtime: Runtime,
    pub(super) module: Option<InstalledProgram>,
    pub(super) active: Option<OwnedExecution>,
    output: Arc<Mutex<Output>>,
}

impl Session {
    pub(super) fn new() -> Result<Self, String> {
        let output = Arc::new(Mutex::new(Output::default()));
        #[cfg(feature = "source")]
        let engine = output::engine(output.clone()).map_err(construction_error)?;
        #[cfg(feature = "source")]
        let installation = engine.native_installation().clone();
        #[cfg(not(feature = "source"))]
        let installation = output::installation(output.clone()).map_err(construction_error)?;
        let runtime = installation.runtime(Default::default());
        Ok(Self {
            #[cfg(feature = "source")]
            engine,
            installation,
            runtime,
            module: None,
            active: None,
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
        // A fresh analysis session bounds retained source history between requests.
        let engine = self.engine.new_session(Default::default());
        let program = match engine.compile_to_program(
            SourceFile::new("memory://main.kgr", source),
            Default::default(),
        ) {
            Ok(program) => program,
            Err(error) => {
                return self.respond(diagnostics::source_error(&error, engine.source_session()));
            }
        };
        self.load(program)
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
        let artifact = match BytecodeArtifact::from_bytes(bytes) {
            Ok(artifact) => artifact,
            Err(error) => return self.reject("WEB_ARTIFACT_DECODE", &error),
        };
        match Program::from_artifact(artifact, &Default::default(), &Default::default()) {
            Ok(program) => self.load(program),
            Err(error) => self.reject("WEB_ARTIFACT_VALIDATION", error),
        }
    }

    pub(super) fn start(&mut self) -> String {
        if self.active.is_some() {
            return self.reject("WEB_BUSY", "one run is already active");
        }
        let Some(module) = &self.module else {
            return self.reject("WEB_NO_PROGRAM", "compile or load an artifact first");
        };
        let result = self
            .runtime
            .select_program(module)
            .map_err(EmbeddingError::from)
            .and_then(|module| {
                self.runtime
                    .start(&module, ProgramEntry::Main, &[], Default::default())
                    .map_err(EmbeddingError::from)
            });
        match result {
            Ok(active) => {
                self.active = Some(active);
                self.respond(Response::new("runnable"))
            }
            Err(error) => self.respond(Response::error(WebError::sdk(&error))),
        }
    }

    pub(super) fn drive(&mut self, slice: u32) -> String {
        if slice == 0 || slice > MAX_SLICE {
            return self.reject("WEB_SLICE_LIMIT", "slice must be in 1..=100000");
        }
        let Some(active) = &self.active else {
            return self.reject("WEB_NO_RUN", "start a run first");
        };
        let response = match self.runtime.drive(
            active,
            NonZeroUsize::new(slice as usize).expect("positive slice"),
        ) {
            Ok(DriveResult::Runnable) => Response::new("runnable"),
            Ok(DriveResult::Waiting) => Response::new("waiting"),
            Ok(DriveResult::Complete(result)) => {
                self.active.take();
                match result {
                    Ok(root) => match OwnedResult::rooted(&root, &mut self.runtime) {
                        Ok(result) => Response {
                            result: Some(result),
                            ..Response::new("complete")
                        },
                        Err(error) => Response::error(error),
                    },
                    Err(error) => Response::error(WebError::sdk(&EmbeddingError::from(error))),
                }
            }
            Err(error) => {
                // Keep the owner available for explicit reset/retirement on API errors.
                Response::error(WebError::sdk(&EmbeddingError::from(error)))
            }
        };
        self.respond(response)
    }

    pub(super) fn cancel(&mut self) {
        if let Some(active) = &self.active {
            active.cancel();
        }
    }

    pub(super) fn reset(&mut self) -> String {
        self.cancel();
        self.active.take();
        if let Err(error) = self.runtime.drain_retired_executions() {
            return self.respond(Response::error(WebError::sdk(&EmbeddingError::from(error))));
        }
        self.module = None;
        self.runtime = self.installation.runtime(Default::default());
        self.respond(Response::new("idle"))
    }

    pub(super) fn drain_output(&mut self) -> String {
        self.respond(Response::new("output"))
    }

    fn load(&mut self, program: Program) -> String {
        let mut runtime = self.installation.runtime(Default::default());
        match runtime.load_program(&program, Default::default()) {
            Ok(module) => {
                self.module = Some(module);
                self.runtime = runtime;
                self.respond(Response::new("ready"))
            }
            Err(error) => self.respond(Response::error(WebError::runtime(&error))),
        }
    }

    fn reject(&mut self, code: &str, message: impl Display) -> String {
        self.respond(Response::error(WebError::new(code, message)))
    }

    fn respond(&self, response: Response) -> String {
        output::respond(&self.output, response)
    }
}

fn construction_error(error: EmbeddingError) -> String {
    Response::error(WebError::sdk(&error)).json()
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
        self.active.take();
        // Explicit reset reports cleanup failures; Drop cannot report a JSON response.
        let _ = self.runtime.drain_retired_executions();
    }
}
