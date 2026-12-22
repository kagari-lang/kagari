//! One retained analysis handoff shared by checking, linting and compilation.

use crate::{
    CompileResult,
    engine::{
        packages::PackageBuildInput,
        source::{CheckedModule, analysis_error, inputs::CheckedInputs, units::LibraryContext},
        source_providers::SourceProviders,
    },
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::imports::ModuleOrderError;
use kagari_sema::{
    db::ProjectView,
    program::{CheckedProgram, ProgramCheckError, update::SourceChanges},
};
use kagari_source::{identity::FileId, presentation::DiagnosticReport};
use std::{num::NonZeroUsize, sync::Arc};

/// A recoverable root analysis under the engine's sealed native declarations.
/// Retains the same facts for optional tools and strict checking; changing tool
/// severity does not parse or type-check source again.
#[derive(Debug)]
pub struct SourceAnalysis {
    pub(super) snapshot: ProjectView,
    pub(super) root: FileId,
    pub(super) inputs: Arc<CheckedInputs>,
}

impl SourceAnalysis {
    pub(super) fn capture(
        snapshot: ProjectView,
        root: FileId,
        provenance: Option<PackageBuildInput>,
        source_providers: Arc<SourceProviders>,
        libraries: Option<LibraryContext>,
    ) -> CompileResult<Self> {
        let inputs =
            CheckedInputs::capture(&snapshot, root, provenance, source_providers, libraries)?;
        Ok(Self {
            snapshot,
            root,
            inputs,
        })
    }

    pub(crate) fn inputs(&self) -> &Arc<CheckedInputs> {
        &self.inputs
    }

    pub fn snapshot(&self) -> &ProjectView {
        &self.snapshot
    }

    pub fn root(&self) -> FileId {
        self.root
    }

    /// Requires an error-free closure using the existing HIR checked-program gate.
    /// Uses the project's exact lowering and lazily checks the reachable source bodies.
    pub fn check(&self, cancel: &CancellationToken) -> CompileResult<CheckedModule> {
        self.check_with_jobs(NonZeroUsize::MIN, cancel)
    }

    pub(super) fn check_with_jobs(
        &self,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        self.check_candidate(jobs, None, cancel)
            .map(|(checked, _)| checked)
    }

    pub(super) fn check_update(
        &self,
        baseline: &CheckedProgram,
        cancel: &CancellationToken,
    ) -> CompileResult<(CheckedModule, SourceChanges)> {
        self.check_candidate(NonZeroUsize::MIN, Some(baseline), cancel)
    }

    pub(super) fn program_error(&self, error: ProgramCheckError) -> EmbeddingError {
        let snapshot = &self.snapshot;
        match error {
            ProgramCheckError::Cancelled => EmbeddingError::Cancelled,
            ProgramCheckError::Preparation(error) => analysis_error(error),
            ProgramCheckError::Update(message) | ProgramCheckError::Exports(message) => {
                EmbeddingError::Source { message }
            }

            ProgramCheckError::MissingFile(file) => EmbeddingError::Source {
                message: format!("missing source file {file:?}"),
            },
            ProgramCheckError::InvalidSourceUnit(file) => EmbeddingError::Source {
                message: format!("invalid source unit for file {file:?}"),
            },
            ProgramCheckError::UnresolvedTypes(file) => EmbeddingError::Source {
                message: format!("unresolved signature types for file {file:?}"),
            },
            ProgramCheckError::Diagnostics(records) => {
                let records = records
                    .into_iter()
                    .map(|record| {
                        snapshot.diagnostic_record(record.file, &record.diagnostic, |source| {
                            self.inputs.diagnostic_source(source)
                        })
                    })
                    .collect();
                EmbeddingError::Diagnostics {
                    report: DiagnosticReport::capture(records, |id| snapshot.source(id)),
                }
            }
            ProgramCheckError::Graph(error) => {
                let module = match error {
                    ModuleOrderError::Cancelled => return EmbeddingError::Cancelled,
                    ModuleOrderError::InvalidImports(module) => module,
                    ModuleOrderError::Missing(module) => {
                        return EmbeddingError::Source {
                            message: format!("missing source module {module}"),
                        };
                    }
                };
                let node = snapshot
                    .module_graph()
                    .node(&module)
                    .expect("failed graph node");
                let diagnostics = node
                    .imports
                    .diagnostics
                    .iter()
                    .map(|diagnostic| {
                        snapshot.diagnostic_record(node.file, diagnostic, |source| {
                            self.inputs.diagnostic_source(source)
                        })
                    })
                    .collect();
                EmbeddingError::Diagnostics {
                    report: DiagnosticReport::capture(diagnostics, |id| snapshot.source(id)),
                }
            }
        }
    }

    fn check_candidate(
        &self,
        jobs: NonZeroUsize,
        baseline: Option<&CheckedProgram>,
        cancel: &CancellationToken,
    ) -> CompileResult<(CheckedModule, SourceChanges)> {
        let analysis = self
            .snapshot
            .module(self.root)
            .ok_or_else(|| EmbeddingError::Source {
                message: "file is absent from this source snapshot".into(),
            })?;
        let source = analysis.source();

        let snapshot = &self.snapshot;
        let (program, changes) = match baseline {
            Some(installed) => snapshot.check_update(self.root, installed, cancel),
            None => snapshot
                .check_program_with_jobs(self.root, jobs, cancel)
                .map(|program| (program, SourceChanges::default())),
        }
        .map_err(|error| self.program_error(error))?;
        Ok((
            CheckedModule {
                source_name: source.name().to_owned(),
                program,
                inputs: self.inputs().clone(),
            },
            changes,
        ))
    }
}
