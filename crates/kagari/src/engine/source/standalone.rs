//! Explicit source roots without project, lockfile or library discovery.

use super::{
    CheckedModule, SourceSession,
    analysis::SourceAnalysis,
    analysis_error,
    discovery::{self, Sources, display_name},
    driver::Driver,
    inputs::{copy_source_text, source_error},
    units::{LibraryInputs, LibraryUnit, Selection},
};
use crate::{CompileResult, engine::input::read_bounded, error::EmbeddingError};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, observe};
use kagari_compiler::source::COMPILER_FINGERPRINT;

use kagari_package::{
    error::PackageError, filesystem::FilesystemSources, modules::ModuleDiscovery,
};
use kagari_source::{
    identity::FileId,
    source::{MAX_SOURCE_DOCUMENT_BYTES, SourceFile},
    source_database::{CapturedSource, SourceSnapshot, normalize_source_name},
};
use kagari_types::arithmetic::OverflowPolicy;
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

/// One explicit root with its authored files, provider selection and analysis
/// limits fixed at capture. Holds the session and observer until consumed.
pub struct StandaloneCapture<'a> {
    session: &'a SourceSession,
    driver: Driver<'a>,
    mode: SourceMode,
    inputs: Vec<PathBuf>,
    authored: SourceSnapshot,
    prepared: SourceSnapshot,
    root: FileId,
    environment: String,
    selection: Option<Selection>,
    libraries: LibraryInputs,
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

impl<'a> Driver<'a> {
    /// Capture and check the same explicit root as [SourceSession::compile_standalone].
    pub fn compile_standalone(
        self,
        session: &SourceSession,
        path: &Path,
        mode: SourceMode,
        name: Option<&str>,
        cancel: &CancellationToken,
    ) -> CompileResult<Standalone> {
        self.capture_standalone(session, path, mode, name, cancel)?
            .compile(cancel)
    }

    /// Capture a root for [Self::check] or linting with the same selection rules
    /// as [SourceSession::analyze_standalone].
    pub fn analyze_standalone(
        self,
        session: &SourceSession,
        path: &Path,
        mode: SourceMode,
        name: Option<&str>,
        cancel: &CancellationToken,
    ) -> CompileResult<(SourceAnalysis, Vec<PathBuf>)> {
        self.capture_standalone(session, path, mode, name, cancel)?
            .analyze(cancel)
    }

    /// Acquire and validate an explicit root without starting semantic analysis.
    /// Discovery follows [SourceSession::analyze_standalone]. A complete set of
    /// authored documents replaces the session's sources atomically here, before
    /// provider assembly, even if the caller later reuses an existing product.
    /// Acquisition errors and cancellation before that replacement leave the
    /// previous documents intact.
    pub fn capture_standalone<'input>(
        mut self,
        session: &'input SourceSession,
        path: &Path,
        mode: SourceMode,
        name: Option<&str>,
        cancel: &CancellationToken,
    ) -> CompileResult<StandaloneCapture<'input>>
    where
        'a: 'input,
    {
        let _stage = observe::span("standalone.capture");
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let path = Path::new(session.sources.borrow().root()).join(path);
        let capture = match mode {
            SourceMode::SingleFile => single(&path, name, cancel)?,
            SourceMode::ModuleTree => modules(&path, name, &mut self, cancel)?,
        };
        let authored = session.sources.borrow_mut().replace_captured(
            capture.documents,
            Default::default(),
            cancel,
        )?;
        let root = authored
            .module(&capture.root)
            .ok_or_else(|| source_error("missing standalone root"))?
            .id();
        let source =
            session.prepare_snapshot(authored.clone(), [capture.root.package()], cancel)?;
        let prepared = session.assemble_source(source, false, cancel)?;
        let environment = environment(session, cancel)?;
        Ok(StandaloneCapture {
            session,
            driver: self,
            mode,
            inputs: capture.inputs,
            authored,
            prepared,
            root,
            environment,
            selection: capture.selection,
            libraries: LibraryInputs::default(),
        })
    }
}

/// Select the lifetime of the checked library implementations.
#[derive(Clone, Copy)]
pub enum LibraryOutput {
    /// Keep only the serialized pair.
    Files,
    /// Also detach checked suppliers for later in-process roots.
    InProcess,
}

impl StandaloneCapture<'_> {
    /// The captured physical paths, in the order of [Standalone::inputs].
    pub fn inputs(&self) -> &[PathBuf] {
        &self.inputs
    }

    /// Identify the acquired source graph, provider contracts, compiler contract
    /// and analysis settings. Includes physical origins, independent of session
    /// file IDs and revisions. Product options and artifact integrity remain the
    /// caller's responsibility. Returns an error on cancellation or changed limits.
    pub fn fingerprint(&self, cancel: &CancellationToken) -> CompileResult<String> {
        let _stage = observe::span("input.match");
        self.validate(cancel)?;
        let mut hash = Hasher::new_derive_key("kagari standalone compiler input v1");
        hash.update(self.session.source_providers.fingerprint());
        field(&mut hash, COMPILER_FINGERPRINT);
        field(&mut hash, &self.environment);
        self.libraries.fingerprint(&mut hash, cancel)?;
        hash.update(&[match self.mode {
            SourceMode::SingleFile => 0,
            SourceMode::ModuleTree => 1,
        }]);
        // A loose root can have a logical name different from its physical path.
        hash.update(&(self.inputs.len() as u64).to_le_bytes());
        for path in &self.inputs {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            field(&mut hash, utf8(path)?);
        }
        // SourceSnapshot iteration follows session-local FileId allocation.
        let mut documents = self.authored.files().collect::<Vec<_>>();
        documents.sort_unstable_by(|a, b| a.module_identity().cmp(b.module_identity()));
        hash.update(&(documents.len() as u64).to_le_bytes());
        for document in documents {
            fingerprint_document(&mut hash, document, cancel)?;
        }
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        Ok(hash.finalize().to_hex().to_string())
    }

    /// Attach an explicit library closure. Verifies the inventory, rejects
    /// conflicting selections and adds aliases only to the declaring importers.
    /// External pairs require independent checking. A local producer can
    /// share checked facts and original documents under the same selection.
    pub fn with_libraries(
        mut self,
        inputs: LibraryInputs,
        overflow: OverflowPolicy,
        cancel: &CancellationToken,
    ) -> CompileResult<Self> {
        self.validate(cancel)?;
        if !self.libraries.is_empty() {
            return Err(source_error("library graph already attached"));
        }
        if !inputs.is_empty() {
            let root = self
                .authored
                .file(self.root)
                .ok_or_else(|| source_error("missing standalone root"))?;
            self.prepared = inputs.assemble(
                self.prepared,
                root.module_identity().package(),
                &self.session.source_providers,
                &self.environment,
                overflow,
                cancel,
            )?;
            self.libraries = inputs;
        }
        Ok(self)
    }

    /// Produce a checked library pair for a named input. A loose single file
    /// needs an explicit name. Only [`LibraryOutput::InProcess`] retains checked
    /// implementations and documents for later compilations. Serializing the
    /// pair always discards this process-local evidence.
    /// Returns ordinary source or unit validation errors.
    pub fn compile_library(
        self,
        output: LibraryOutput,
        overflow: OverflowPolicy,
        cancel: &CancellationToken,
    ) -> CompileResult<LibraryUnit> {
        let _stage = observe::span("standalone.library");
        self.validate(cancel)?;
        let selection = self
            .selection
            .clone()
            .ok_or_else(|| source_error("a library requires a named source root"))?;
        let header = self.libraries.header(
            selection,
            &self.session.source_providers,
            &self.environment,
            overflow,
        )?;
        let authored = self.authored.clone();
        let checked = self.compile(cancel)?.checked;
        LibraryUnit::emit(header, &authored, &checked, output, cancel)
    }

    /// Check the frozen sources without reopening files or replacing newer
    /// session documents. Fails on changed limits, cancellation or source errors.
    pub fn compile(self, cancel: &CancellationToken) -> CompileResult<Standalone> {
        let driver = self.driver;
        let (analysis, inputs) = self.analyze(cancel)?;
        Ok(Standalone {
            checked: driver.check(&analysis, cancel)?,
            inputs,
        })
    }

    fn analyze(self, cancel: &CancellationToken) -> CompileResult<(SourceAnalysis, Vec<PathBuf>)> {
        let _stage = observe::span("standalone.analyze");
        self.validate(cancel)?;
        let documents = self
            .libraries
            .documents(&mut self.session.analysis.borrow_mut(), cancel)?;
        let prepared = self
            .prepared
            .include_files(documents.iter().cloned(), cancel)?;
        let suppliers = self.libraries.suppliers();
        let snapshot = self
            .driver
            .with_suppliers(&suppliers)
            .snapshots(self.session, cancel)(prepared)?;
        let analysis = SourceAnalysis::capture(
            snapshot,
            self.root,
            None,
            self.session.source_providers.clone(),
            self.libraries.context(),
        )?;
        self.libraries.verify(&analysis, &documents, cancel)?;
        Ok((analysis, self.inputs))
    }

    fn validate(&self, cancel: &CancellationToken) -> CompileResult<()> {
        if self.environment != environment(self.session, cancel)? {
            return Err(source_error(
                "analysis limits changed; capture the standalone source again",
            ));
        }
        Ok(())
    }
}

pub(super) fn environment(
    session: &SourceSession,
    cancel: &CancellationToken,
) -> CompileResult<String> {
    session
        .analysis
        .borrow()
        .environment_fingerprint(cancel)
        .map_err(analysis_error)
}

pub(super) fn fingerprint_document(
    hash: &mut Hasher,
    document: &SourceFile,
    cancel: &CancellationToken,
) -> CompileResult<()> {
    cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
    let module = document.module_identity();
    field(hash, module.package().as_str());
    hash.update(&(module.path_len() as u64).to_le_bytes());
    for segment in module.segments() {
        field(hash, segment);
    }
    field(hash, document.name());
    fingerprint_text(hash, document.text(), cancel)
}

pub(super) fn fingerprint_text(
    hash: &mut Hasher,
    text: &str,
    cancel: &CancellationToken,
) -> CompileResult<()> {
    hash.update(&(text.len() as u64).to_le_bytes());
    for chunk in text.as_bytes().chunks(64 * 1024) {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        hash.update(chunk);
    }
    Ok(())
}

fn field(hash: &mut Hasher, text: &str) {
    hash.update(&(text.len() as u64).to_le_bytes());
    hash.update(text.as_bytes());
}

struct Capture {
    root: ModuleIdentity,
    selection: Option<Selection>,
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
    let bytes = read_bounded(&physical, MAX_SOURCE_DOCUMENT_BYTES, cancel).map_err(|error| {
        if error.is_cancelled() {
            EmbeddingError::Cancelled
        } else {
            input_error(format!("failed to read file: {error}"))
        }
    })?;
    let text =
        String::from_utf8(bytes).map_err(|error| input_error(format!("invalid UTF-8: {error}")))?;
    Ok(Capture {
        selection: name.map(|name| Selection::new(name, origin)),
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
    let selection = Some(Selection::new(name, &tree.files[entry].origin));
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
        selection,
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

pub(super) fn named_root(origin: &str, name: &str) -> CompileResult<ModuleIdentity> {
    if matches!(name, "" | "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(source_error(format!("invalid standalone name {name:?}")));
    }
    let origin = normalize_source_name(origin)?;
    let mut hash = Hasher::new_derive_key("kagari standalone root v1");
    field(&mut hash, &origin);
    field(&mut hash, name);
    Ok(ModuleIdentity::root(format!(
        "source-package:{}",
        hash.finalize().to_hex()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, Result, engine::source::ArtifactOptions};
    use kagari_source::source_database::SourceLayer;
    use std::{fs, process};

    #[cfg(feature = "stdlib")]
    use kagari_types::{scalar::BuiltinType, ty::Ty};
    #[cfg(feature = "stdlib")]
    use std::sync::Arc;

    #[cfg(feature = "stdlib")]
    #[test]
    fn checked_units_supply_two_roots_with_distinct_private_demands() -> CompileResult<()> {
        let cancel = CancellationToken::default();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let session = SourceSession::standard(Some(utf8(root)?), &cancel)?;
        let capture = |path: &str, name| {
            Driver::default().capture_standalone(
                &session,
                Path::new(path),
                SourceMode::SingleFile,
                Some(name),
                &cancel,
            )
        };
        let options = ArtifactOptions::default();
        let policy = options.lowering.overflow;
        let rules =
            Arc::new(
                capture("kagari-compiler/tests/fixtures/library-unit.kgr", "rules")?
                    .compile_library(LibraryOutput::InProcess, policy, &cancel)?,
            );
        let mut inputs = LibraryInputs::default();
        inputs.insert(Some("formula"), rules.clone())?;
        let combat = Arc::new(
            capture("kagari-cli/tests/fixtures/units/combat.kgr", "combat")?
                .with_libraries(inputs, policy, &cancel)?
                .compile_library(LibraryOutput::InProcess, policy, &cancel)?,
        );
        for (name, kind) in [("server", BuiltinType::I32), ("second", BuiltinType::F64)] {
            let mut inputs = LibraryInputs::default();
            if name == "server" {
                inputs.insert(Some("combat"), combat.clone())?;
                inputs.insert(None, rules.clone())?;
            } else {
                inputs.insert(Some("rules"), rules.clone())?;
            }
            let (analysis, _) =
                capture(&format!("kagari-cli/tests/fixtures/units/{name}.kgr"), name)?
                    .with_libraries(inputs, policy, &cancel)?
                    .analyze(&cancel)?;
            assert!(analysis.snapshot.supplier_reused(rules.package()), "{name}");
            if name == "server" {
                assert!(analysis.snapshot.supplier_reused(combat.package()));
            }
            let checked = analysis.check(&cancel)?;
            let lowered = checked.lower(&options.lowering)?;
            let program = lowered.into_program()?;
            for function in ["calculate", "adjust"] {
                let mut instances = program
                    .program()
                    .functions
                    .iter()
                    .map(|body| &body.identity)
                    .filter(|id| {
                        id.module().package() == rules.package()
                            && id.declaration.name() == Some(function)
                    });
                assert_eq!(instances.next().unwrap().arguments, [Ty::builtin(kind)]);
                assert!(
                    instances.next().is_none(),
                    "unrequested instance of {function}"
                );
            }
        }
        Ok(())
    }

    struct Fixture(PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn standalone_capture_freezes_documents_and_rejects_changed_limits() -> Result<()> {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("target")
            .join(format!("standalone-capture-{}", process::id()));
        fs::create_dir(&directory)?;
        let fixture = Fixture(directory);
        let original = include_str!("../../../tests/fixtures/sdk/v1/src/a.kgr");
        let edited = include_str!("../../../tests/fixtures/sdk/v1/src/b.kgr");
        let entry = include_str!("../../../tests/fixtures/sdk/v1/src/lib.kgr");
        fs::write(fixture.0.join("lib.kgr"), entry)?;
        fs::write(fixture.0.join("a.kgr"), original)?;
        fs::write(fixture.0.join("b.kgr"), edited)?;

        let cancel = CancellationToken::default();
        let session = SourceSession::core(Some(utf8(&fixture.0)?), &cancel)?;
        let driver = Driver::default();
        let root = Path::new("lib.kgr");
        let capture =
            || driver.capture_standalone(&session, root, SourceMode::ModuleTree, None, &cancel);
        let first = capture()?;
        let fingerprint = first.fingerprint(&cancel)?;
        let paths = first.inputs().to_owned();
        let cancelled = CancellationToken::default();
        cancelled.cancel();
        assert!(matches!(
            first.fingerprint(&cancelled),
            Err(EmbeddingError::Cancelled)
        ));

        // A different file allocation order must not change the identity.
        let peer = session.new_session();
        peer.set_source("b.kgr", edited.to_owned(), SourceLayer::Base)?;
        let equivalent =
            driver.capture_standalone(&peer, root, SourceMode::ModuleTree, None, &cancel)?;
        assert_eq!(equivalent.fingerprint(&cancel)?, fingerprint);
        assert!(matches!(
            equivalent.compile(&cancelled),
            Err(EmbeddingError::Cancelled)
        ));

        let installed = Engine::builder()
            .module("game", |module| module.func("score", || 42i32))?
            .build()?
            .source_session(Some(utf8(&fixture.0)?))?;
        let extended =
            driver.capture_standalone(&installed, root, SourceMode::ModuleTree, None, &cancel)?;
        assert_ne!(extended.fingerprint(&cancel)?, fingerprint);

        fs::write(fixture.0.join("a.kgr"), edited)?;
        let next = capture()?;
        let updated = next.fingerprint(&cancel)?;
        assert_ne!(fingerprint, updated);
        assert_eq!(first.fingerprint(&cancel)?, fingerprint);
        let compiled = first.compile(&cancel)?;
        assert_eq!(compiled.inputs, paths);
        let child = compiled.checked.module_identity().child("a").unwrap();
        let checked = compiled.checked.inputs().sources().module(&child).unwrap();
        assert_eq!(checked.text(), original);
        assert_eq!(
            session.source_snapshot().module(&child).unwrap().text(),
            edited
        );

        session.set_max_semantic_diagnostics(17);
        assert!(
            matches!(next.compile(&cancel), Err(EmbeddingError::Source { message })
            if message.contains("analysis limits changed"))
        );
        assert_ne!(capture()?.fingerprint(&cancel)?, updated);
        Ok(())
    }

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
