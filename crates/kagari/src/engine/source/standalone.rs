//! Explicit source roots without project, lockfile or library discovery.

use super::{
    CheckedModule, SourceSession,
    analysis::SourceAnalysis,
    discovery::{self, Sources, display_name},
    driver::Driver,
    inputs::{copy_source_text, source_error},
};
use crate::{CompileResult, engine::input::read_bounded, error::EmbeddingError};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::source::MAX_SOURCE_BYTES;
use kagari_package::{
    error::PackageError, filesystem::FilesystemSources, modules::ModuleDiscovery,
};
use kagari_source::source_database::{CapturedSource, normalize_source_name};
use std::path::{Path, PathBuf};

/// Which files an explicit source request may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceMode {
    /// Read only the named document, preserving the loose script convention.
    SingleFile,
    /// Follow declared modules within the root document's parent directory.
    ModuleTree,
}

/// One checked root and the physical sources read for this request.
#[derive(Debug)]
pub struct Standalone {
    pub checked: CheckedModule,
    /// Absolute paths in ascending path order. These exclude absent candidates
    /// and embedded providers and cannot alone certify discovery freshness.
    pub inputs: Vec<PathBuf>,
}

impl SourceSession {
    /// Require a fully checked standalone root before lowering or export.
    /// Uses the same capture as [Self::analyze_standalone] and returns source
    /// diagnostics on a failed check.
    pub fn compile_standalone(
        &self,
        path: &Path,
        mode: SourceMode,
        name: Option<&str>,
        cancel: &CancellationToken,
    ) -> CompileResult<Standalone> {
        Driver::default().compile_standalone(self, path, mode, name, cancel)
    }

    /// Capture an explicit root for checking and linting with this session's
    /// providers and analysis limits. Inputs have the order of [Standalone::inputs].
    ///
    /// Relative paths resolve against the session root. An unnamed single file
    /// retains its loose identity. Other roots use the physical source origin
    /// and logical name, which defaults to the requested file stem.
    ///
    /// Acquisition failures leave the previous documents unchanged. A complete
    /// capture replaces the session's documents before semantic checking, as
    /// with package requests. Returns input, cancellation or compilation errors.
    pub fn analyze_standalone(
        &self,
        path: &Path,
        mode: SourceMode,
        name: Option<&str>,
        cancel: &CancellationToken,
    ) -> CompileResult<(SourceAnalysis, Vec<PathBuf>)> {
        Driver::default().analyze_standalone(self, path, mode, name, cancel)
    }
}

impl Driver<'_> {
    /// Capture and check the same explicit root as [SourceSession::compile_standalone].
    pub fn compile_standalone(
        self,
        session: &SourceSession,
        path: &Path,
        mode: SourceMode,
        name: Option<&str>,
        cancel: &CancellationToken,
    ) -> CompileResult<Standalone> {
        let (analysis, inputs) = self.analyze_standalone(session, path, mode, name, cancel)?;
        Ok(Standalone {
            checked: self.check(&analysis, cancel)?,
            inputs,
        })
    }

    /// Capture a root for [Self::check] or linting with the same selection rules
    /// as [SourceSession::analyze_standalone].
    pub fn analyze_standalone(
        mut self,
        session: &SourceSession,
        path: &Path,
        mode: SourceMode,
        name: Option<&str>,
        cancel: &CancellationToken,
    ) -> CompileResult<(SourceAnalysis, Vec<PathBuf>)> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let path = Path::new(session.sources.borrow().root()).join(path);
        let capture = match mode {
            SourceMode::SingleFile => single(&path, name, cancel)?,
            SourceMode::ModuleTree => modules(&path, name, &mut self, cancel)?,
        };
        let source = session.sources.borrow_mut().replace_captured(
            capture.documents,
            Default::default(),
            cancel,
        )?;
        let file = source
            .module(&capture.root)
            .ok_or_else(|| source_error("missing standalone root"))?
            .id();
        let source = session.prepare_snapshot(source, [capture.root.package()], cancel)?;
        let analysis = session.analyze_snapshot(source, file, self, cancel)?;
        Ok((analysis, capture.inputs))
    }
}

struct Capture {
    root: ModuleIdentity,
    documents: Vec<CapturedSource>,
    inputs: Vec<PathBuf>,
}

fn single(path: &Path, name: Option<&str>, cancel: &CancellationToken) -> CompileResult<Capture> {
    let key = normalize_source_name(utf8(path)?)?;
    let input_error = |message: String| {
        EmbeddingError::from(PackageError::Input {
            origin: key.clone(),
            range: None,
            message,
        })
    };
    let physical = path
        .canonicalize()
        .map_err(|error| input_error(format!("failed to read file: {error}")))?;
    let origin = utf8(&physical)?;
    let root = match name {
        Some(name) => named_root(origin, name)?,
        None => ModuleIdentity::single_file(&key),
    };
    let bytes = read_bounded(&physical, MAX_SOURCE_BYTES, cancel).map_err(|error| {
        if error.is_cancelled() {
            EmbeddingError::Cancelled
        } else {
            input_error(format!("failed to read file: {error}"))
        }
    })?;
    let text =
        String::from_utf8(bytes).map_err(|error| input_error(format!("invalid UTF-8: {error}")))?;
    Ok(Capture {
        documents: vec![CapturedSource {
            key: key.clone(),
            display_name: key,
            module: root.clone(),
            text,
        }],
        root,
        inputs: vec![PathBuf::from(origin)],
    })
}

fn modules(
    path: &Path,
    name: Option<&str>,
    driver: &mut Driver<'_>,
    cancel: &CancellationToken,
) -> CompileResult<Capture> {
    let directory = path
        .parent()
        .ok_or_else(|| source_error("missing source directory"))?;
    let entry = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| source_error("invalid source filename"))?;
    let name = name
        .or_else(|| path.file_stem()?.to_str())
        .ok_or_else(|| source_error("missing source name"))?;
    let files = FilesystemSources::new(directory)?;
    let discovery = ModuleDiscovery::load(&Sources(&files), entry, Default::default(), cancel)?;
    if !discovery.files().is_empty() {
        driver.parsed(cancel)?;
    }
    discovery::validate([&discovery], cancel)?;
    let tree = discovery.into_complete()?;
    let root = named_root(&tree.files[entry].origin, name)?;
    let mut documents = Vec::with_capacity(tree.modules.len());
    let mut inputs = Vec::with_capacity(tree.files.len());
    for (segments, location) in tree.modules {
        let file = &tree.files[&location.file];
        inputs.push(PathBuf::from(&file.origin));
        documents.push(CapturedSource {
            key: file.origin.clone(),
            display_name: file.origin.clone(),
            module: root
                .join(&segments)
                .map_err(|error| source_error(error.to_string()))?,
            text: copy_source_text(&file.text, cancel)?,
        });
    }
    inputs.sort_unstable();
    Ok(Capture {
        root,
        documents,
        inputs,
    })
}

fn utf8(path: &Path) -> CompileResult<&str> {
    path.to_str()
        .map(display_name)
        .ok_or_else(|| source_error("non-UTF-8 source path"))
}

fn named_root(origin: &str, name: &str) -> CompileResult<ModuleIdentity> {
    if matches!(name, "" | "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(source_error(format!("invalid standalone name {name:?}")));
    }
    let origin = normalize_source_name(origin)?;
    let mut hash = Hasher::new_derive_key("kagari standalone root v1");
    for field in [origin.as_str(), name] {
        hash.update(&(field.len() as u64).to_le_bytes());
        hash.update(field.as_bytes());
    }
    Ok(ModuleIdentity::root(format!(
        "source-standalone:{}",
        hash.finalize().to_hex()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::source::ArtifactOptions;

    #[test]
    fn standalone_requests_isolate_roots_and_preserve_cancelled_inputs() -> CompileResult<()> {
        let cancel = CancellationToken::default();
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sdk");
        let session = SourceSession::core(Some(display_name(fixtures)), &cancel)?;
        let first = session.compile_standalone(
            Path::new("v1/src/lib.kgr"),
            SourceMode::ModuleTree,
            None,
            &cancel,
        )?;
        assert_eq!(
            first
                .inputs
                .iter()
                .map(|file| file.file_name().unwrap().to_str().unwrap())
                .collect::<Vec<_>>(),
            ["a.kgr", "b.kgr", "lib.kgr"]
        );
        let previous = session.source_snapshot();
        let other = Path::new("different/src/lib.kgr");
        let cancelled = CancellationToken::default();
        cancelled.cancel();
        assert!(matches!(
            session.compile_standalone(other, SourceMode::ModuleTree, None, &cancelled),
            Err(EmbeddingError::Cancelled)
        ));
        assert_eq!(session.source_snapshot().revision(), previous.revision());
        let options = ArtifactOptions::default();
        let lowered = first.checked.lower(&options.lowering)?;
        options.lowering.cancel.cancel();
        assert!(matches!(
            lowered.render_mir(),
            Err(EmbeddingError::Cancelled)
        ));
        assert!(matches!(
            lowered.into_artifact(false),
            Err(EmbeddingError::Cancelled)
        ));

        let second = session.compile_standalone(other, SourceMode::ModuleTree, None, &cancel)?;
        let original = first.checked.module_identity();
        assert_ne!(second.checked.module_identity(), original);
        assert_eq!(session.source_snapshot().files().count(), 1);
        assert!(session.source_snapshot().module(original).is_none());
        assert!(previous.module(original).is_some());

        let renamed =
            session.compile_standalone(other, SourceMode::ModuleTree, Some("rules"), &cancel)?;
        assert_ne!(
            renamed.checked.module_identity(),
            second.checked.module_identity()
        );
        let script =
            session.compile_standalone(other, SourceMode::SingleFile, Some("rules"), &cancel)?;
        assert_eq!(
            script.checked.module_identity(),
            renamed.checked.module_identity()
        );
        let loose = session.compile_standalone(other, SourceMode::SingleFile, None, &cancel)?;
        assert_eq!(
            loose.checked.module_identity(),
            &ModuleIdentity::single_file(&loose.checked.source_name)
        );
        Ok(())
    }
}
