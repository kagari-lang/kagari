//! Match bundled adapter selectors to authored Native declarations in a checked source capture.

mod signature;
mod target;
#[cfg(test)]
mod tests;

use crate::declaration_export::ModuleDecl;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{
        ModuleIdentity,
        definition::{DefinitionId, DefinitionIdError},
    },
};
use kagari_runtime::error::RuntimeError;
use kagari_sema::{
    analysis::error::AnalysisError,
    compile_input::program::SourceInputError,
    db::{ModuleView, ProjectView, SemanticDb},
};
use kagari_source::{
    diagnostic::{Diagnostic, Severity},
    identity::{FileId, Revision},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::declaration::FnSignatureCore;
use std::collections::HashSet;
use target::OwnedTarget;
use thiserror::Error;

/// An authored, local implementation, independent of its signature and Rust adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum NativeTarget<'a> {
    /// A top-level `native fn`, not an imported or re-exported name.
    Function { name: &'a str },
    /// A `native fn` in a trait, not a required method or a Script default.
    #[cfg(test)]
    TraitDefault {
        trait_name: &'a str,
        method: &'a str,
    },
    /// An explicit Native override or inherent method. `header` is the complete
    /// written impl header, from `impl` through any `where` clause, excluding
    /// attributes and the opening brace. Trivia is ignored, not token boundaries.
    ImplMethod { header: &'a str, method: &'a str },
}

/// Selectors for the exact borrowed declaration, in adapter order.
pub(super) struct NativeSelectors<'a> {
    declaration: &'a ModuleDecl,
    targets: Vec<OwnedTarget>,
}

impl<'a> NativeSelectors<'a> {
    pub(super) fn new(declaration: &'a ModuleDecl) -> Self {
        Self {
            declaration,
            targets: Vec::new(),
        }
    }

    pub(super) fn push(&mut self, target: NativeTarget<'_>) -> Result<(), BindingError> {
        let target = OwnedTarget::new(target)?;
        if self.targets.contains(&target) {
            return Err(BindingError::DuplicateTarget {
                module: self.declaration.identity().clone(),
                target: target.to_string(),
            });
        }
        self.targets.push(target);
        Ok(())
    }
}

/// A pending binding could not be associated with a checked provider declaration.
#[derive(Debug, Error)]
pub enum BindingError {
    #[error("expected an impl header beginning with `impl`: `{0}`")]
    InvalidImplHeader(String),
    #[error("provider source `{0}` is missing or differs from the captured declaration")]
    CaptureMismatch(ModuleIdentity),
    #[error("invalid provider signature in `{module}`: {diagnostic}")]
    InvalidProvider {
        module: ModuleIdentity,
        diagnostic: Box<Diagnostic>,
    },
    #[error("no local declaration matches {target} in `{module}`")]
    MissingTarget {
        module: ModuleIdentity,
        target: String,
    },
    #[error("more than one local declaration matches {target} in `{module}`")]
    AmbiguousTarget {
        module: ModuleIdentity,
        target: String,
    },
    #[error("{target} in `{module}` is not an authored Native implementation")]
    NotNative {
        module: ModuleIdentity,
        target: String,
    },
    #[error("duplicate binding for {target} in `{module}`")]
    DuplicateTarget {
        module: ModuleIdentity,
        target: String,
    },
    #[error("missing or incomplete checked signature for {target} in `{module}`")]
    InvalidSignature {
        module: ModuleIdentity,
        target: String,
    },
    #[error("invalid checked signature for {target} in `{module}`: {error:?}")]
    CheckedSignature {
        module: ModuleIdentity,
        target: String,
        error: Box<SourceInputError>,
    },
    #[error("source binding preparation cancelled")]
    Cancelled,
    #[error(transparent)]
    Analysis(#[from] AnalysisError),
    #[error(transparent)]
    DefinitionId(#[from] DefinitionIdError),
    #[error(transparent)]
    Contract(#[from] Box<RuntimeError>),
}

impl From<Cancelled> for BindingError {
    fn from(_: Cancelled) -> Self {
        Self::Cancelled
    }
}

/// Check bindings against the exact provider capture, not future callers' sources.
/// Checking and target selection share one request: different package projections
/// can retain the same physical file revisions while resolving names differently.
pub(super) fn check_bindings(
    analysis: &mut SemanticDb,
    source: SourceSnapshot,
    bindings: Vec<NativeSelectors<'_>>,
    cancel: &CancellationToken,
) -> Result<(ProjectView, Vec<CheckedNativeBinding>), BindingError> {
    let captured = bindings
        .iter()
        .map(|bindings| {
            cancel.check()?;
            CapturedModuleDecl::new(bindings.declaration, &source)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let providers = analysis.snapshot(source, cancel)?;
    for file in providers.modules() {
        cancel.check()?;
        if let Some(diagnostic) = file
            .signature_diagnostics(cancel)?
            .iter()
            .find(|d| d.severity == Severity::Error)
        {
            return Err(BindingError::InvalidProvider {
                module: file.source().module_identity().clone(),
                diagnostic: Box::new(diagnostic.clone()),
            });
        }
    }

    let mut checked = Vec::new();
    let mut seen = HashSet::new();
    for (captured, bindings) in captured.into_iter().zip(bindings) {
        cancel.check()?;
        let file = captured.checked_file(&providers)?;
        for target in bindings.targets {
            cancel.check()?;
            let selected = target.select(file, cancel)?;
            let (id, signature) = signature::project(file, &target, &selected, cancel)?;
            if !seen.insert(id.clone()) {
                return Err(BindingError::DuplicateTarget {
                    module: captured.declaration.identity().clone(),
                    target: target.to_string(),
                });
            }
            checked.push(CheckedNativeBinding { id, signature });
        }
    }
    cancel.check()?;
    Ok((providers, checked))
}

struct CapturedModuleDecl<'a> {
    declaration: &'a ModuleDecl,
    file: FileId,
    revision: Revision,
    source_revision: Revision,
}

impl<'a> CapturedModuleDecl<'a> {
    fn new(declaration: &'a ModuleDecl, source: &SourceSnapshot) -> Result<Self, BindingError> {
        let file = source
            .module(declaration.identity())
            .filter(|file| matches_declaration(file, declaration))
            .ok_or_else(|| BindingError::CaptureMismatch(declaration.identity().clone()))?;
        Ok(Self {
            declaration,
            file: file.id(),
            revision: source.revision(),
            source_revision: file.revision(),
        })
    }

    fn checked_file<'p>(&self, providers: &'p ProjectView) -> Result<ModuleView<'p>, BindingError> {
        providers
            .module(self.file)
            .filter(|file| {
                providers.revision() == self.revision
                    && file.source().revision() == self.source_revision
                    && matches_declaration(file.source(), self.declaration)
            })
            .ok_or_else(|| BindingError::CaptureMismatch(self.declaration.identity().clone()))
    }
}

fn matches_declaration(file: &SourceFile, declaration: &ModuleDecl) -> bool {
    file.module_identity() == declaration.identity()
        && file.inline_range().is_none()
        && file.text() == declaration.text()
}

/// A checked authored target and its policy-free signature.
pub(super) struct CheckedNativeBinding {
    pub(super) id: DefinitionId,
    pub(super) signature: FnSignatureCore,
}
