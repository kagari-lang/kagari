//! Filesystem export of scoped Host declarations for independent editor processes.

use kagari_common::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_hir::native::render::DeclarationExport;
use kagari_package::{error::PackageError, filesystem::read_declaration_project};
use kagari_source::{
    declaration_tree::{self, DeclarationTreeError},
    diagnostic::Diagnostic,
    source::SourceFile,
};
use kagari_syntax::parser::parse;
use kagari_types::declaration::{module::DeclarationError, package::DeclarationPackage};
use std::path::Path;
use thiserror::Error;

/// The complete declaration set could not be rendered or published.
#[derive(Debug, Error)]
pub enum DeclarationExportError {
    #[error("cannot resolve project declaration directory: {0}")]
    Project(#[from] PackageError),
    #[error("cannot assemble declaration packages: {0}")]
    Assembly(#[from] DeclarationError),
    #[error("cannot render declarations for {module}: {source}")]
    Render {
        module: ModuleIdentity,
        #[source]
        source: DeclarationError,
    },
    #[error("invalid generated declarations in {module}: {diagnostic}")]
    Syntax {
        module: ModuleIdentity,
        diagnostic: Box<Diagnostic>,
    },
    #[error(transparent)]
    Directory(#[from] DeclarationTreeError),
}

/// Export to the directory selected by the editor for the given `Kagari.toml`.
///
/// A top-level `declarations_dir` overrides `target/kagari/declarations`, relative
/// to the manifest. A missing or invalid manifest is an error, not a request to
/// use the default. No script sources, package graph or runtime bindings are needed.
/// Publication has the same behavior and errors as [`export_declarations`].
pub fn export_project_declarations(
    packages: &[DeclarationPackage<'_>],
    manifest_path: impl AsRef<Path>,
) -> Result<(), DeclarationExportError> {
    let (_, directory) =
        read_declaration_project(manifest_path.as_ref(), &CancellationToken::default())?;
    export_declarations(packages, directory)
}

/// Write a complete set of editable-language declarations for an independent editor.
///
/// Packages supply their direct dependency names and selected module declarations. A
/// type-only provider (e.g. from a verified source catalog) is checked but not written.
/// Each record carries its own immutable definition scope; no Host instance, callback,
/// or user project is needed. The caller chooses both the build trigger and the
/// destination directory. An empty set removes all previously exported modules.
///
/// Returns an error for unrepresentable references, invalid generated syntax, or
/// publication failure. Rendering and parsing finish before any live files are
/// replaced. This checks the generated syntax, not compile-time legality in a
/// future project or the availability of runtime bindings.
pub fn export_declarations(
    packages: &[DeclarationPackage<'_>],
    output_dir: impl AsRef<Path>,
) -> Result<(), DeclarationExportError> {
    let cancel = CancellationToken::default();
    let batch = DeclarationExport::assemble(packages, &cancel)?;
    let mut documents = Vec::new();
    for module in batch.modules() {
        let rendered =
            batch
                .render(module, &cancel)
                .map_err(|source| DeclarationExportError::Render {
                    module: module.clone(),
                    source,
                })?;
        let file = SourceFile::new(module.to_string(), &rendered.text);
        let parsed = parse(&file, Default::default(), &cancel).expect("private uncancelled token");
        if let Some(diagnostic) = parsed.diagnostics().first() {
            return Err(DeclarationExportError::Syntax {
                module: module.clone(),
                diagnostic: Box::new(diagnostic.clone()),
            });
        }
        documents.push((module.clone(), rendered.text));
    }
    Ok(declaration_tree::publish(output_dir.as_ref(), documents)?)
}
