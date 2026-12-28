//! Compile-time reflection for external Rust tools.
//!
//! Select an explicit package from an immutable frontend snapshot with
//! [`Declarations::for_package`]. The selection borrows the same syntax and
//! declaration facts as the editor. It does not check bodies or run scripts.
//! Consumers own generation and feed ordinary sources to the normal build.

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
    span::Span,
};
use kagari_hir::hir::item::Module as HirModule;
use kagari_sema::db::{ModuleView, ProjectView};
use kagari_source::{diagnostic::Diagnostic, identity::FileSpan, source::SourceFile};
use thiserror::Error;

pub mod attributes;
pub mod declaration;
pub mod semantics;
pub mod syntax;

#[cfg(test)]
mod tests;

/// Reasons a source selection cannot be used for declaration reflection.
#[derive(Debug, Error)]
pub enum SelectionError {
    #[error("declaration selection cancelled")]
    Cancelled,

    #[error("no source modules for package {0}")]
    Missing(PackageId),

    #[error("multiple sources for module {0}")]
    Ambiguous(ModuleIdentity),

    #[error("{file}: {diagnostic}")]
    Syntax {
        file: String,
        diagnostic: Box<Diagnostic>,
    },
}

/// A single package in one frontend snapshot, ordered by logical module path.
#[derive(Debug)]
pub struct Declarations<'a> {
    project: &'a ProjectView,
    modules: Vec<Module<'a>>,
}

impl<'a> Declarations<'a> {
    /// Select the package's authored modules, including inline children.
    ///
    /// Imports and types can still be unresolved. Reject ambiguous owners,
    /// missing packages, invalid syntax and cancellation before exposing data.
    /// Dependencies and installed declarations require their own selection.
    /// The caller supplies a complete input graph. Use the package loader to
    /// discover external siblings before creating a filesystem or virtual view.
    pub fn for_package(
        project: &'a ProjectView,
        package: &PackageId,
        cancel: &CancellationToken,
    ) -> Result<Self, SelectionError> {
        let mut modules = Vec::new();
        // The resolved namespace graph keeps one representative per path.
        // Inspect all source owners so an ambiguous recovery cannot hide one.
        for view in project.modules() {
            cancel.check().map_err(|_| SelectionError::Cancelled)?;
            if view.identity().package() != package {
                continue;
            }
            let parse = view.syntax().physical_parse();
            if let Some(diagnostic) = parse.diagnostics().first() {
                return Err(SelectionError::Syntax {
                    file: parse.source().name().to_owned(),
                    diagnostic: Box::new(diagnostic.clone()),
                });
            }
            modules.push(Module { view });
        }
        modules.sort_unstable_by(|a, b| a.identity().cmp(b.identity()));
        cancel.check().map_err(|_| SelectionError::Cancelled)?;
        if modules.is_empty() {
            return Err(SelectionError::Missing(package.clone()));
        }
        for pair in modules.windows(2) {
            if pair[0].identity() == pair[1].identity() {
                return Err(SelectionError::Ambiguous(pair[0].identity().clone()));
            }
        }
        Ok(Self { project, modules })
    }

    /// Visit the selected modules. Poll the caller's cancellation token
    /// between items when performing long traversals.
    pub fn modules(&self) -> impl ExactSizeIterator<Item = Module<'a>> + '_ {
        self.modules.iter().copied()
    }
}

/// An authored module. Inline modules share the parent's physical text.
#[derive(Clone, Copy, Debug)]
pub struct Module<'a> {
    view: ModuleView<'a>,
}

impl<'a> Module<'a> {
    fn hir(self) -> &'a HirModule {
        &self.view.lowered().module
    }

    fn location(self, span: Span) -> FileSpan {
        self.source()
            .span(span)
            .expect("HIR site belongs to its physical source")
    }

    /// Fully qualified package and module identity.
    pub fn identity(self) -> &'a ModuleIdentity {
        self.view.identity()
    }

    /// The exact source revision underlying this logical module.
    pub fn source(self) -> &'a SourceFile {
        self.view.source()
    }
}
