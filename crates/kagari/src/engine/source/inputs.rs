//! Detached compilation inputs; neither engine state nor executable evidence.

use crate::{
    CompileResult,
    engine::{
        packages::PackageBuildInput,
        source::{
            CheckedModule, analysis::SourceAnalysis, analysis_error, is_foundation_file,
            is_foundation_package, units::LibraryContext,
        },
        source_providers::SourceProviders,
    },
    error::EmbeddingError,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::ModuleIdentity,
};
use kagari_compiler::source::COMPILER_FINGERPRINT;
use kagari_sema::{
    analysis::inputs::AnalysisInputs,
    db::{ProjectView, SemanticReuse, SourceReuse},
};
use kagari_source::{
    identity::FileId,
    presentation::DiagnosticSource,
    source::{MAX_SOURCE_DOCUMENT_BYTES, SourceFile},
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    iter,
    sync::Arc,
};

/// The new capture owns membership and package scopes. Only whole
/// documents with identical logical and physical inputs can keep their
/// parse, lowering and source locations across reacquisition.
pub(super) fn share_documents<'a>(
    files: impl Iterator<Item = &'a Arc<SourceFile>>,
    captured: SourceSnapshot,
    cancel: &CancellationToken,
) -> CompileResult<SourceSnapshot> {
    let mut previous = BTreeMap::new();
    for file in files {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        if file.inline_range().is_none() && file.copied_sources().next().is_none() {
            if captured
                .file(file.id())
                .is_some_and(|current| Arc::ptr_eq(current, file))
            {
                continue;
            }
            previous.insert(file.module_identity(), file);
        }
    }
    if previous.is_empty() {
        return Ok(captured);
    }
    let mut retained = Vec::new();
    let changed = captured.project_modules(
        |file| {
            let owner = file.module_identity();
            if let Some(&old) = previous.get(owner)
                && old.name() == file.name()
                && old.text() == file.text()
            {
                retained.push(old.clone());
                None
            } else {
                Some(owner.clone())
            }
        },
        captured.packages().clone(),
        cancel,
    )?;
    Ok(changed.include_files(retained, cancel)?)
}

/// Exact authored documents and declaration environment used by one source analysis.
/// Package acquisition is provenance, not permission to read sources again. After
/// edits, `sources` is authoritative; provenance still describes the original capture.
#[derive(Debug, Clone)]
pub(crate) struct CheckedInputs {
    sources: SourceSnapshot,
    environment: Arc<AnalysisInputs>,
    // Detached results are an optimization shared by candidates, never a
    // source of inputs or evidence that a candidate was published.
    pub(super) semantic_reuse: SemanticReuse,
    pub(super) source_reuse: SourceReuse,
    pub(super) source_providers: Arc<SourceProviders>,
    root: ModuleIdentity,
    pub(super) libraries: Option<LibraryContext>,
    provenance: Option<PackageBuildInput>,
    edited: bool,
    compiler_contract: &'static str,
}

/// Physical edits already resolved by the SDK batch owner. No function-target
/// resolution or partial-definition splicing occurs at this boundary.
#[derive(Debug, Clone)]
pub(crate) enum SourceEdit {
    /// Resolved physical document from this capsule, not public update authority.
    #[cfg(test)]
    Document {
        file: FileId,
        text: String,
    },
    Replace {
        name: String,
        text: String,
    },
    #[cfg(test)]
    Add {
        name: String,
        module: ModuleIdentity,
        text: String,
    },
}

impl CheckedInputs {
    pub(super) fn capture(
        snapshot: &ProjectView,
        root: FileId,
        provenance: Option<PackageBuildInput>,
        source_providers: Arc<SourceProviders>,
        libraries: Option<LibraryContext>,
    ) -> CompileResult<Arc<Self>> {
        let root = snapshot
            .module(root)
            .ok_or_else(|| source_error("file is absent from this source snapshot"))?;
        Ok(Arc::new(Self {
            sources: snapshot.physical_sources().clone(),
            environment: snapshot.inputs().clone(),
            semantic_reuse: snapshot.semantic_reuse(),
            source_reuse: snapshot.source_reuse(),
            source_providers,
            root: root.source().module_identity().clone(),
            provenance,
            libraries,
            edited: false,
            compiler_contract: COMPILER_FINGERPRINT,
        }))
    }

    /// Check another root in this exact standalone projection. Keep the
    /// physical source index and parse handles shared with the consumer.
    pub(super) fn supplier(&self, root: &ModuleIdentity) -> Arc<Self> {
        Arc::new(Self {
            root: root.clone(),
            libraries: None,
            ..self.clone()
        })
    }

    pub(super) fn documents(&self) -> impl Iterator<Item = &Arc<SourceFile>> {
        self.sources.files()
    }

    #[cfg(test)]
    pub(crate) fn sources(&self) -> &SourceSnapshot {
        &self.sources
    }

    pub(crate) fn environment(&self) -> &Arc<AnalysisInputs> {
        &self.environment
    }

    pub(crate) fn root(&self) -> &ModuleIdentity {
        &self.root
    }

    pub(crate) fn provenance(&self) -> Option<&PackageBuildInput> {
        self.provenance.as_ref()
    }

    pub(crate) fn package_fingerprint(&self) -> Option<&str> {
        (!self.edited)
            .then(|| self.provenance.as_ref().map(PackageBuildInput::fingerprint))
            .flatten()
    }

    fn database(&self, cancel: &CancellationToken) -> CompileResult<SourceDatabase> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        SourceDatabase::new(self.environment().source_root()).map_err(Into::into)
    }

    pub(super) fn diagnostic_source(&self, file: &SourceFile) -> DiagnosticSource {
        if self
            .libraries
            .as_ref()
            .is_some_and(|units| units.contains(file.module_identity().package()))
            || self.source_providers.is_generated(file.module_identity())
        {
            DiagnosticSource::Generated
        } else if self.is_foundation_document(file)
            || file.module_identity().package() != self.root.package()
        {
            DiagnosticSource::ReadOnly
        } else {
            DiagnosticSource::Editable
        }
    }

    fn is_foundation_document(&self, file: &SourceFile) -> bool {
        is_foundation_file(file)
            || self
                .libraries
                .as_ref()
                .is_some_and(|units| units.contains(file.module_identity().package()))
            || is_foundation_package(file.module_identity().package())
            || self
                .source_providers
                .owns_package(file.module_identity().package())
    }

    /// Bound an untrusted iterator before copying each replacement. Search
    /// newest IDs first because installed provider files often precede the
    /// project. Target resolution still checks every name and its owner.
    pub(super) fn replacement_slots<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> impl Iterator<Item = Result<(), Cancelled>> + 'a {
        self.sources.files().rev().filter_map(move |file| {
            let ready = cancel.check();
            (ready.is_err() || !self.is_foundation_document(file)).then_some(ready)
        })
    }

    /// Forms one complete candidate without changing this capture or acquiring packages.
    /// Replacements preserve physical module mappings; additions must name an already
    /// captured package. Duplicate normalized document targets reject atomically.
    pub(crate) fn with_edits(
        &self,
        edits: impl IntoIterator<Item = SourceEdit>,
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let mut database = self.database(cancel)?;
        let mut targets = BTreeMap::new();
        let mut modified = BTreeSet::new();
        let mut documents = Vec::new();
        for edit in edits {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            #[cfg(test)]
            if let SourceEdit::Document { file, text } = edit {
                let source = self
                    .sources
                    .file(file)
                    .ok_or_else(|| source_error("foreign captured document"))?;
                self.replace_document(source, text, &mut modified, &mut documents, cancel)?;
                continue;
            }
            let name = match &edit {
                SourceEdit::Replace { name, .. } => name,
                #[cfg(test)]
                SourceEdit::Add { name, .. } => name,
                #[cfg(test)]
                SourceEdit::Document { .. } => unreachable!(),
            };
            let Entry::Vacant(target) = targets.entry(database.source_name(name)?) else {
                return Err(source_error(format!(
                    "duplicate physical source edit: {name}"
                )));
            };
            target.insert((edit, None));
        }
        // Equal display names can belong to distinct packages. Match all
        // requested paths in one pass, retaining only the selected files.
        if !targets.is_empty() {
            for source in self.sources.files() {
                cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                let key = database.source_name(source.name())?;
                if let Some((_, found)) = targets.get_mut(&key)
                    && found.replace(source).is_some()
                {
                    return Err(source_error(format!("ambiguous captured document: {key}")));
                }
            }
        }
        for (name, (edit, existing)) in targets {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            match (edit, existing) {
                #[cfg(test)]
                (SourceEdit::Document { .. }, _) => unreachable!("resolved by file identity"),
                (SourceEdit::Replace { text, .. }, Some(source)) => {
                    self.replace_document(source, text, &mut modified, &mut documents, cancel)?;
                }
                (SourceEdit::Replace { .. }, None) => {
                    return Err(source_error(format!("unknown captured document: {name}")));
                }
                #[cfg(test)]
                (SourceEdit::Add { .. }, Some(_)) => {
                    return Err(source_error(format!(
                        "captured document already exists: {name}"
                    )));
                }
                #[cfg(test)]
                (SourceEdit::Add { module, text, .. }, None) => {
                    if is_foundation_package(module.package())
                        || self.source_providers.owns_package(module.package())
                    {
                        return Err(source_error(format!(
                            "cannot add a document to foundation package: {}",
                            module.package().as_str()
                        )));
                    }
                    let captured = self.sources.packages().scope(module.package()).is_some()
                        || self
                            .sources
                            .files()
                            .any(|file| file.module_identity().package() == module.package());
                    if !captured {
                        return Err(source_error(format!(
                            "cannot acquire package in source edit: {}",
                            module.package().as_str()
                        )));
                    }
                    capture_document(&mut documents, &name, &module, text, cancel)?;
                }
            }
        }
        let retained = self
            .sources
            .files()
            .filter(|source| !modified.contains(&source.id()))
            .cloned();
        let edited = self.edited || !documents.is_empty();
        let sources = database
            .replace_captured(documents, self.sources.packages().clone(), cancel)?
            .include_files(retained, cancel)?;
        Ok(Arc::new(Self {
            sources,
            environment: self.environment.clone(),
            semantic_reuse: self.semantic_reuse.clone(),
            source_reuse: self.source_reuse.clone(),
            source_providers: self.source_providers.clone(),
            root: self.root.clone(),
            provenance: self.provenance.clone(),
            libraries: self.libraries.clone(),
            edited,
            compiler_contract: self.compiler_contract,
        }))
    }

    fn replace_document(
        &self,
        source: &SourceFile,
        text: String,
        modified: &mut BTreeSet<FileId>,
        documents: &mut Vec<CapturedSource>,
        cancel: &CancellationToken,
    ) -> CompileResult<()> {
        if !modified.insert(source.id()) {
            return Err(source_error("duplicate physical source edit"));
        }
        if source.inline_range().is_some() {
            return Err(source_error("cannot edit a non-physical source view"));
        }
        if self.is_foundation_document(source) {
            return Err(source_error(format!(
                "cannot replace packaged foundation document: {}",
                source.name()
            )));
        }
        capture_document(
            documents,
            source.name(),
            source.module_identity(),
            text,
            cancel,
        )
    }

    /// Checks the complete frozen snapshot in a fresh analysis database.
    pub(crate) fn recheck(
        self: &Arc<Self>,
        cancel: &CancellationToken,
    ) -> CompileResult<CheckedModule> {
        self.analyze(cancel)?.check(cancel)
    }

    pub(crate) fn analyze(
        self: &Arc<Self>,
        cancel: &CancellationToken,
    ) -> CompileResult<SourceAnalysis> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        // Acquisition checked the provider files. Edits cannot replace
        // those Arcs or change the captured package environment.
        let mut database = self.environment.database()?;
        database.set_semantic_reuse(&self.semantic_reuse);
        let snapshot = self
            .source_reuse
            .snapshot(&mut database, self.sources.clone(), cancel)
            .map_err(analysis_error)?;
        let root = snapshot
            .modules()
            .find(|file| file.source().module_identity() == &self.root)
            .ok_or_else(|| source_error(format!("captured root is absent: {}", self.root)))?
            .source()
            .id();
        let inputs = Arc::new(Self {
            source_reuse: snapshot.source_reuse(),
            ..self.as_ref().clone()
        });
        Ok(SourceAnalysis {
            snapshot,
            root,
            inputs,
        })
    }
}

fn capture_document(
    documents: &mut Vec<CapturedSource>,
    name: &str,
    module: &ModuleIdentity,
    text: String,
    cancel: &CancellationToken,
) -> CompileResult<()> {
    validate_source_size(text.len())?;
    documents.push(CapturedSource {
        // Display origins can coincide across packages.
        key: format!("capsule://document/{}", documents.len()),
        display_name: copy_source_text(name, cancel)?,
        module: module.clone(),
        text,
    });
    Ok(())
}

pub(super) fn validate_source_size(bytes: usize) -> CompileResult<()> {
    if bytes > MAX_SOURCE_DOCUMENT_BYTES {
        return Err(source_error("document exceeds the source coordinate range"));
    }
    Ok(())
}

pub(crate) fn source_text_buffer(
    bytes: usize,
    cancel: &CancellationToken,
) -> CompileResult<String> {
    cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
    validate_source_size(bytes)?;
    let mut text = String::new();
    text.try_reserve_exact(bytes)
        .map_err(|error| source_error(format!("cannot reserve source text: {error}")))?;
    Ok(text)
}

pub(crate) fn copy_source_text(text: &str, cancel: &CancellationToken) -> CompileResult<String> {
    let mut copied = source_text_buffer(text.len(), cancel)?;
    append_source_text(&mut copied, text, cancel)?;
    Ok(copied)
}

pub(crate) fn append_source_text(
    output: &mut String,
    text: &str,
    cancel: &CancellationToken,
) -> CompileResult<()> {
    cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
    for chunk in source_text_chunks(text, cancel) {
        output.push_str(chunk?);
    }
    cancel.check().map_err(|_| EmbeddingError::Cancelled)
}

fn source_text_chunks<'a>(
    mut text: &'a str,
    cancel: &'a CancellationToken,
) -> impl Iterator<Item = CompileResult<&'a str>> {
    // Checkpoint interval only: the source limit above owns the resource policy.
    const COPY_CHUNK_BYTES: usize = 64 * 1024;
    iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        if cancel.check().is_err() {
            text = "";
            return Some(Err(EmbeddingError::Cancelled));
        }
        let mut end = text.len().min(COPY_CHUNK_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let (chunk, rest) = text.split_at(end);
        text = rest;
        Some(Ok(chunk))
    })
}

pub(super) fn source_error(message: impl Into<String>) -> EmbeddingError {
    EmbeddingError::Source {
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "stdlib")]
    use crate::Engine;
    use crate::engine::{
        core_engine,
        source::{SourceSession, prepare},
    };
    use kagari_core_source::packaged_modules;
    #[cfg(feature = "stdlib")]
    use kagari_package::{modules::VirtualSources, project::ProjectInputs};
    use kagari_sema::{db::SemanticCacheLimits, typeck::const_budget::ConstLimits};
    use kagari_source::{
        package::{PackageEnvironment, PackageScope},
        source_database::SourceLayer,
    };
    use kagari_syntax::parser::ParseLimits;

    fn core_session() -> SourceSession {
        SourceSession::core(None, &Default::default()).unwrap()
    }

    #[test]
    fn source_size_matches_the_coordinate_range() {
        assert!(validate_source_size(MAX_SOURCE_DOCUMENT_BYTES).is_ok());
        assert!(validate_source_size(MAX_SOURCE_DOCUMENT_BYTES + 1).is_err());
    }

    #[test]
    fn source_text_copy_observes_cancellation_between_utf8_chunks() {
        let text = format!("{}🦀{}", "a".repeat(64 * 1024 - 1), "π".repeat(64 * 1024));
        let cancel = CancellationToken::default();
        let mut chunks = source_text_chunks(&text, &cancel);
        assert_eq!(chunks.next().unwrap().unwrap().len(), 64 * 1024 - 1);
        cancel.cancel();
        assert!(matches!(
            chunks.next(),
            Some(Err(EmbeddingError::Cancelled))
        ));
        assert!(chunks.next().is_none());
        assert!(matches!(
            copy_source_text(&text, &cancel),
            Err(EmbeddingError::Cancelled)
        ));
        assert_eq!(
            copy_source_text(&text, &CancellationToken::default()).unwrap(),
            text
        );
        assert!(matches!(
            copy_source_text("", &cancel),
            Err(EmbeddingError::Cancelled)
        ));
    }

    fn execute(checked: &CheckedModule) -> i32 {
        let cancel = CancellationToken::default();
        let product = prepare(checked, &Default::default()).unwrap();
        let program = core_engine(&cancel)
            .unwrap()
            .link(product, &cancel)
            .unwrap();
        let answer = program.bind::<(), i32>("answer").unwrap();
        program
            .runtime(Default::default())
            .call_with_cancel(answer, (), &cancel)
            .unwrap()
    }

    #[test]
    fn detached_inputs_keep_source_settings_after_the_session_is_dropped() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<CheckedInputs>();
        let cancel = CancellationToken::default();
        let session = SourceSession::core(Some("/capsule"), &cancel).unwrap();
        let const_limits = ConstLimits {
            max_steps: Some(1234),
            max_depth: 31,
        };
        let parse_limits = ParseLimits {
            max_nesting: 50,
            ..Default::default()
        };
        session.set_const_limits(const_limits);
        session.set_parse_limits(parse_limits);
        session.set_max_semantic_diagnostics(23);
        let file = session
            .set_source(
                "main.kgr",
                "pub fn answer() -> i32 { 42 }".into(),
                SourceLayer::Base,
            )
            .unwrap();
        let snapshot = session
            .analyze_inputs(
                session.source_snapshot(),
                false,
                Default::default(),
                &cancel,
            )
            .unwrap();
        let analysis =
            SourceAnalysis::capture(snapshot, file, None, session.source_providers.clone(), None)
                .unwrap();
        let environment = analysis.inputs().environment().clone();
        session.set_const_limits(Default::default());
        session.set_parse_limits(Default::default());
        session.set_max_semantic_diagnostics(1);
        let checked = analysis.check(&cancel).unwrap();
        let capture = checked.inputs();
        assert!(Arc::ptr_eq(capture.environment(), &environment));
        cancel.cancel();
        drop(session);
        assert_eq!(capture.environment().const_limits(), const_limits);
        assert_eq!(capture.environment().parse_limits(), parse_limits);
        assert_eq!(capture.environment().max_semantic_diagnostics(), 23);
        assert_eq!(capture.environment().source_root(), "/capsule");
        assert_eq!(capture.compiler_contract, COMPILER_FINGERPRINT);
        let rebuilt = capture.recheck(&CancellationToken::default()).unwrap();
        assert_eq!(execute(&rebuilt), 42);
        assert!(matches!(
            capture.recheck(&cancel),
            Err(EmbeddingError::Cancelled)
        ));
    }

    #[test]
    fn direct_candidates_recheck_whole_inputs_without_changing_the_engine() {
        let engine = core_session();
        let checked = engine
            .compile_source(SourceFile::new(
                "main.kgr",
                "use core::array as _; pub fn answer() -> i32 { [0, 0].len() as i32 + 40 }",
            ))
            .unwrap();
        let capsule = checked.inputs();
        let cancel = CancellationToken::default();
        let rebuilt = capsule.recheck(&cancel).unwrap();
        assert_eq!(execute(&rebuilt), 42);
        for builtin in packaged_modules() {
            let captured = rebuilt.inputs().sources().file(builtin.id()).unwrap();
            assert!(Arc::ptr_eq(captured, builtin));
        }
        let name = checked.source_name.clone();
        let candidate = capsule
            .with_edits(
                [SourceEdit::Replace {
                    name: name.clone(),
                    text: "pub fn answer() -> i32 { 43 }".into(),
                }],
                &cancel,
            )
            .unwrap();
        let changed = candidate.recheck(&cancel).unwrap();
        assert_eq!(execute(&changed), 43);
        assert_eq!(execute(&checked), 42);
        assert!(
            engine
                .source_snapshot()
                .files()
                .next()
                .unwrap()
                .text()
                .contains("[0, 0].len()")
        );
        assert_eq!(candidate.root(), checked.module_identity());
        assert!(candidate.provenance().is_none());
        let builtin = &packaged_modules()[0];
        let captured = changed.inputs().sources().file(builtin.id()).unwrap();
        assert!(Arc::ptr_eq(captured, builtin));
        let new_module = builtin.module_identity().child("extension").unwrap();
        for (edit, expected) in [
            (
                SourceEdit::Document {
                    file: builtin.id(),
                    text: String::new(),
                },
                "cannot replace packaged foundation document",
            ),
            (
                SourceEdit::Replace {
                    name: builtin.name().into(),
                    text: String::new(),
                },
                "cannot replace packaged foundation document",
            ),
            (
                SourceEdit::Add {
                    name: "extension.kgr".into(),
                    module: new_module,
                    text: String::new(),
                },
                "cannot add a document to foundation package",
            ),
        ] {
            assert!(matches!(
                capsule.with_edits([edit], &cancel),
                Err(EmbeddingError::Source { message }) if message.contains(expected)
            ));
        }
        for text in ["pub fn answer() -> i32 { true }", "pub fn answer( {"] {
            let invalid = capsule
                .with_edits(
                    [SourceEdit::Replace {
                        name: name.clone(),
                        text: text.into(),
                    }],
                    &cancel,
                )
                .unwrap();
            let error = invalid.recheck(&cancel).unwrap_err();
            let direct = engine
                .compile_source(SourceFile::new(&name, text))
                .unwrap_err();
            let rebuilt = error.diagnostics().expect("replacement diagnostics");
            let direct = direct.diagnostics().expect("direct diagnostics");
            assert_eq!(rebuilt.records().len(), direct.records().len());
            for (rebuilt, direct) in rebuilt.records().iter().zip(direct.records()) {
                assert_eq!(
                    (
                        &rebuilt.code,
                        rebuilt.severity,
                        &rebuilt.message,
                        rebuilt.span.map(|span| span.range),
                        &rebuilt.notes
                    ),
                    (
                        &direct.code,
                        direct.severity,
                        &direct.message,
                        direct.span.map(|span| span.range),
                        &direct.notes
                    )
                );
                assert_eq!(
                    rebuilt
                        .labels
                        .iter()
                        .map(|label| (label.span.range, &label.message))
                        .collect::<Vec<_>>(),
                    direct
                        .labels
                        .iter()
                        .map(|label| (label.span.range, &label.message))
                        .collect::<Vec<_>>()
                );
            }
        }
        let foreign = ModuleIdentity::root("not-captured");
        for edits in [
            vec![SourceEdit::Replace {
                name: "absent.kgr".into(),
                text: String::new(),
            }],
            vec![
                SourceEdit::Replace {
                    name: name.clone(),
                    text: String::new(),
                },
                SourceEdit::Replace {
                    name: name.clone(),
                    text: String::new(),
                },
            ],
            vec![SourceEdit::Add {
                name: "new.kgr".into(),
                module: foreign,
                text: String::new(),
            }],
        ] {
            assert!(matches!(
                capsule.with_edits(edits, &cancel),
                Err(EmbeddingError::Source { .. })
            ));
        }
    }

    #[cfg(feature = "stdlib")]
    #[test]
    fn package_candidates_keep_aliases_mappings_and_acquisition_provenance() {
        let cancel = CancellationToken::default();
        let sources = VirtualSources::new([
            ("Kagari.toml".into(), Arc::from("[package]\nname = 'app'\nversion = '1.0.0'\n[dependencies]\nrules = { path = 'rules' }")),
            ("src/lib.kgr".into(), Arc::from("pub fn answer() -> i32 { rules::value() }")),
            ("rules/Kagari.toml".into(), Arc::from("[package]\nname = 'rules'\nversion = '1.0.0'")),
            ("rules/src/lib.kgr".into(), Arc::from("pub fn value() -> i32 { 42 }")),
        ], &cancel).unwrap().with_source_id("tests/capsule").unwrap();
        let project = ProjectInputs::load(&sources, "", &Default::default(), &cancel).unwrap();
        let package = project.programs().values().next().unwrap();
        let game = Engine::builder()
            .module("game", |m| m.func("score", || 42i32))
            .unwrap()
            .build()
            .unwrap();
        let contract = game.host_contract().unwrap();
        let mut engine = SourceSession::standard(None, &cancel).unwrap();
        let mut peer = engine.new_session();
        peer.bind_host_contract("other", contract.clone(), &cancel)
            .unwrap();
        engine
            .bind_host_contract("api", contract.clone(), &cancel)
            .unwrap();
        let checked = engine.compile_package(package, &cancel).unwrap();
        assert_ne!(
            checked.package_fingerprint().unwrap(),
            peer.package_fingerprint(package, &cancel).unwrap()
        );
        let capture = checked.inputs();
        let packages = capture.sources().packages();
        let aliases = &packages
            .scope(capture.root().package())
            .unwrap()
            .dependency_aliases;
        let rules = &aliases["rules"];
        assert_eq!(aliases["api"].as_str(), "game");
        assert!(!aliases.contains_key("game"));
        assert!(
            !packages
                .scope(rules)
                .unwrap()
                .dependency_aliases
                .contains_key("api")
        );
        assert_eq!(
            capture
                .sources()
                .files()
                .filter(|file| {
                    let owner = file.module_identity().package();
                    owner == capture.root().package() || owner == rules
                })
                .count(),
            2
        );
        let prelude = packages
            .scope(capture.root().package())
            .unwrap()
            .prelude
            .as_ref()
            .unwrap();
        assert_eq!(prelude.package().as_str(), "kagari-std");
        assert!(prelude.path_eq(&["prelude"]));
        let rebuilt = capture.recheck(&cancel).unwrap();
        assert_eq!(execute(&checked), execute(&rebuilt));
        assert_eq!(checked.package_fingerprint(), rebuilt.package_fingerprint());
        let root = capture.sources().module(capture.root()).unwrap();
        let added = capture.root().child("extra").unwrap();
        let candidate = capture
            .with_edits(
                [
                    SourceEdit::Replace {
                        name: root.name().into(),
                        text:
                            "mod extra; pub fn answer() -> i32 { rules::value() + extra::bonus() }"
                                .into(),
                    },
                    SourceEdit::Add {
                        name: "src/extra.kgr".into(),
                        module: added.clone(),
                        text: "pub fn bonus() -> i32 { 1 }".into(),
                    },
                ],
                &cancel,
            )
            .unwrap();
        assert_eq!(candidate.sources().packages(), capture.sources().packages());
        assert!(candidate.sources().module(&added).is_some());
        let changed = candidate.recheck(&cancel).unwrap();
        assert_eq!(execute(&changed), 43);
        assert_eq!(
            changed.package_inputs().unwrap().fingerprint(),
            package.fingerprint()
        );
        assert!(
            changed.package_fingerprint().is_none(),
            "old acquisition fingerprint must not identify edited bytes"
        );
        assert_eq!(execute(&checked), 42);
    }

    #[test]
    fn explicit_snapshot_replay_does_not_collapse_equal_display_origins() {
        let mut engine = core_session();
        engine
            .analysis
            .get_mut()
            .set_semantic_cache_limits(SemanticCacheLimits {
                signatures: 1,
                bodies: 1,
                ..Default::default()
            });
        let cancel = CancellationToken::default();
        let root = ModuleIdentity::root("app");
        let dep = ModuleIdentity::root("rules");
        let packages = PackageEnvironment::new(
            [
                (
                    root.package().clone(),
                    PackageScope {
                        dependency_aliases: [("rules".into(), dep.package().clone())].into(),
                        selection_fingerprint: Some([1; 32].into()),
                        prelude: None,
                    },
                ),
                (
                    dep.package().clone(),
                    PackageScope {
                        dependency_aliases: Default::default(),
                        selection_fingerprint: Some([2; 32].into()),
                        prelude: None,
                    },
                ),
            ]
            .into(),
        )
        .unwrap();
        let mut database = SourceDatabase::new("/capsule").unwrap();
        let snapshot = database
            .replace_captured(
                vec![
                    CapturedSource {
                        key: "host://app".into(),
                        display_name: "src/lib.kgr".into(),
                        module: root.clone(),
                        text: "pub fn answer() -> i32 { rules::value(42) }".into(),
                    },
                    CapturedSource {
                        key: "host://rules".into(),
                        display_name: "src/lib.kgr".into(),
                        module: dep,
                        text: "pub fn value(count: i32) -> i32 { count }".into(),
                    },
                ],
                packages,
                &cancel,
            )
            .unwrap();
        let file = snapshot.module(&root).unwrap().id();
        let checked = engine.compile_snapshot(snapshot, file, &cancel).unwrap();
        let rebuilt = checked.inputs().recheck(&cancel).unwrap();
        assert_eq!(execute(&rebuilt), 42);
        assert_eq!(
            rebuilt
                .inputs()
                .sources()
                .files()
                .filter(|file| file.name() == "src/lib.kgr")
                .count(),
            2
        );
        assert!(rebuilt.package_inputs().is_none());

        let invalid = checked
            .inputs()
            .with_edits(
                [SourceEdit::Document {
                    file,
                    text: r#"pub fn answer() -> i32 { rules::value("42") }"#.into(),
                }],
                &cancel,
            )
            .unwrap();
        let failed = invalid.analyze(&cancel).unwrap();
        let error = failed.check(&cancel).unwrap_err();
        assert!(failed.snapshot().signature_reuse().unwrap().type_surfaces);
        drop(failed);
        drop(invalid);

        // A new signature and body displace the failed candidate in both
        // one-entry pools. Its report must still own both physical sources.
        checked
            .inputs()
            .with_edits(
                [SourceEdit::Document {
                    file,
                    text: "pub fn answer() -> i64 { 43 }".into(),
                }],
                &cancel,
            )
            .unwrap()
            .recheck(&cancel)
            .unwrap();
        let replay = checked.inputs().analyze(&cancel).unwrap();
        let recovered = replay.check(&cancel).unwrap();
        assert!(!replay.snapshot().signature_reuse().unwrap().type_surfaces);
        assert_eq!(execute(&recovered), 42);

        let report = error.diagnostics().expect("cross-package argument error");
        let [record] = report.records() else {
            panic!("{report:?}")
        };
        assert_eq!(record.code, "E0204");
        let [argument, parameter] = record.labels.as_slice() else {
            panic!("{record:?}")
        };
        assert_ne!(argument.span.file, parameter.span.file);
        for span in [argument.span, parameter.span] {
            assert_eq!(report.source(span).unwrap().name(), "src/lib.kgr");
        }
        assert_eq!(report.excerpt(argument.span), Some(r#""42""#));
        assert_eq!(report.excerpt(parameter.span), Some("count: i32"));
        let [suggestion] = record.suggestions.as_slice() else {
            panic!("{record:?}")
        };
        assert_eq!(suggestion.edits()[0].span, argument.span);

        assert!(matches!(
            checked.inputs().with_edits(
                [SourceEdit::Replace {
                    name: "src/lib.kgr".into(),
                    text: String::new()
                }],
                &cancel
            ),
            Err(EmbeddingError::Source { .. })
        ));
    }
}
