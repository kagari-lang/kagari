//! One retained analysis handoff shared by checking, linting and compilation.

use crate::{
    CompileResult,
    engine::{
        packages::PackageBuildInput,
        source::{CheckedModule, analysis_error, inputs::CheckedInputs},
        source_providers::ProviderSelection,
    },
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::imports::ModuleOrderError;
use kagari_sema::{
    db::{ModuleView, ProjectView},
    program::ProgramCheckError,
};
use kagari_source::{diagnostic::Diagnostic, identity::FileId, presentation::DiagnosticRecord};
use std::sync::Arc;

fn diagnostic_record(diagnostic: Diagnostic, file: ModuleView<'_>) -> DiagnosticRecord {
    DiagnosticRecord::from_diagnostic(diagnostic, file.source())
}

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
    #[cfg(test)]
    pub(crate) fn new(
        snapshot: ProjectView,
        root: FileId,
        provenance: Option<PackageBuildInput>,
    ) -> CompileResult<Self> {
        Self::capture(snapshot, root, provenance, None)
    }

    pub(super) fn capture(
        snapshot: ProjectView,
        root: FileId,
        provenance: Option<PackageBuildInput>,
        source_providers: Option<ProviderSelection>,
    ) -> CompileResult<Self> {
        let inputs = CheckedInputs::capture(&snapshot, root, provenance, source_providers)?;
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
        let analysis = self
            .snapshot
            .module(self.root)
            .ok_or_else(|| EmbeddingError::Source {
                message: "file is absent from this source snapshot".into(),
            })?;
        let source = analysis.source();

        let snapshot = &self.snapshot;
        let program = snapshot
            .check_program(self.root, cancel)
            .map_err(|error| match error {
                ProgramCheckError::Cancelled => EmbeddingError::Cancelled,
                ProgramCheckError::Preparation(error) => analysis_error(error),
                ProgramCheckError::Exports(message) => EmbeddingError::Source { message },

                ProgramCheckError::MissingFile(file) => EmbeddingError::Source {
                    message: format!("missing source file {file:?}"),
                },
                ProgramCheckError::InvalidSourceUnit(file) => EmbeddingError::Source {
                    message: format!("invalid source unit for file {file:?}"),
                },
                ProgramCheckError::UnresolvedTypes(file) => EmbeddingError::Source {
                    message: format!("unresolved signature types for file {file:?}"),
                },
                ProgramCheckError::Diagnostics(records) => EmbeddingError::Diagnostics {
                    diagnostics: records
                        .into_iter()
                        .map(|record| {
                            diagnostic_record(
                                record.diagnostic,
                                snapshot.module(record.file).expect("checked module"),
                            )
                        })
                        .collect(),
                },
                ProgramCheckError::Graph(error) => {
                    let failed = match error {
                        ModuleOrderError::Cancelled => return EmbeddingError::Cancelled,
                        ModuleOrderError::InvalidImports(module) => vec![module],
                        ModuleOrderError::Missing(module) => {
                            return EmbeddingError::Source {
                                message: format!("missing source module {module}"),
                            };
                        }
                    };
                    let mut diagnostics = Vec::new();
                    for module in failed {
                        let node = snapshot
                            .module_graph()
                            .node(&module)
                            .expect("failed graph node");
                        let file = snapshot.module(node.file).expect("graph source");
                        diagnostics.extend(
                            node.imports
                                .diagnostics
                                .iter()
                                .cloned()
                                .map(|diagnostic| diagnostic_record(diagnostic, file)),
                        );
                    }
                    EmbeddingError::Diagnostics { diagnostics }
                }
            })?;
        Ok(CheckedModule {
            source_name: source.name().to_owned(),
            program,
            inputs: self.inputs().clone(),
        })
    }
}
