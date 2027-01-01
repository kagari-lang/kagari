//! Filesystem export of authored module source for independent editor processes.

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, ModuleIdentityError},
};
use kagari_package::{error::PackageError, filesystem::read_declaration_project};
use kagari_source::{
    declaration_tree::{self, DeclarationTreeError, profile},
    diagnostic::Diagnostic,
    source::SourceFile,
};
use kagari_syntax::parser::parse;
use std::path::Path;
use thiserror::Error;

/// An immutable Kagari source document bound to a canonical module owner.
#[derive(Debug, Clone)]
pub struct ModuleDecl {
    identity: ModuleIdentity,
    text: String,
}

impl ModuleDecl {
    /// Bind the exact source text to `identity` without parsing or resolving it.
    ///
    /// # Errors
    ///
    /// Returns [`DeclarationError`] if the identity is not a valid source owner.
    pub fn from_source(
        identity: ModuleIdentity,
        text: impl Into<String>,
    ) -> Result<Self, DeclarationError> {
        identity
            .validate_source()
            .map_err(|source| DeclarationError::InvalidOwner {
                module: identity.clone(),
                source,
            })?;
        Ok(Self {
            identity,
            text: text.into(),
        })
    }

    /// The selected package and module path, independent of any file or import name.
    pub fn identity(&self) -> &ModuleIdentity {
        &self.identity
    }

    /// The exact text supplied at construction.
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// A source document could not be bound to its module owner.
#[derive(Debug, Error)]
pub enum DeclarationError {
    #[error("invalid source declaration owner `{module}`: {source}")]
    InvalidOwner {
        module: ModuleIdentity,
        #[source]
        source: ModuleIdentityError,
    },
}

/// The complete declaration set could not be validated or published.
#[derive(Debug, Error)]
pub enum DeclarationExportError {
    #[error("cannot resolve project declaration directory: {0}")]
    Project(#[from] PackageError),
    #[error("invalid declaration syntax in {module}: {diagnostic}")]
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
/// to the manifest. No script sources, package graph or runtime bindings are loaded.
///
/// # Errors
///
/// Returns an error for a missing or invalid manifest, or if [`export_declarations`] fails.
/// An invalid manifest does not fall back to the default directory.
pub fn export_project_declarations(
    modules: &[ModuleDecl],
    manifest_path: impl AsRef<Path>,
) -> Result<(), DeclarationExportError> {
    let (_, directory) =
        read_declaration_project(manifest_path.as_ref(), &CancellationToken::default())?;
    export_declarations(modules, directory)
}

/// Publish the complete set of declaration documents without changing their bytes.
///
/// An empty set removes all previously exported modules. Use a dedicated output directory
/// and ensure exclusive write access, as required by [`declaration_tree::publish`].
///
/// # Errors
///
/// Invalid syntax, duplicate owners and invalid tree layouts are rejected before writing.
/// No dependency resolution, type checking or executable validation is performed.
/// An I/O failure during publication can leave the tree absent or incomplete.
pub fn export_declarations(
    modules: &[ModuleDecl],
    output_dir: impl AsRef<Path>,
) -> Result<(), DeclarationExportError> {
    publish(
        modules,
        output_dir.as_ref(),
        None,
        None,
        &CancellationToken::default(),
    )
}

pub(crate) fn publish(
    modules: &[ModuleDecl],
    output_dir: &Path,
    selection: Option<&[&str]>,
    packages: Option<&profile::PackageProjection>,
    cancel: &CancellationToken,
) -> Result<(), DeclarationExportError> {
    for module in modules {
        let file = SourceFile::new_in_module(
            module.identity.to_string(),
            module.text(),
            module.identity.clone(),
        )
        .expect("validated declaration owner");
        let parsed =
            parse(&file, Default::default(), cancel).map_err(|_| PackageError::Cancelled)?;
        if let Some(diagnostic) = parsed.diagnostics().first() {
            return Err(DeclarationExportError::Syntax {
                module: module.identity.clone(),
                diagnostic: Box::new(diagnostic.clone()),
            });
        }
    }
    let documents = modules
        .iter()
        .map(|module| (module.identity.clone(), module.text.clone()))
        .collect();
    cancel.check().map_err(|_| PackageError::Cancelled)?;
    match selection {
        Some(groups) => profile::publish(output_dir, documents, groups, packages)?,
        None => declaration_tree::publish(output_dir, documents)?,
    }
    Ok(())
}
