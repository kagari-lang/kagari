//! Detached compilation inputs; neither engine state nor executable evidence.

use crate::{
    CompileResult,
    engine::{
        packages::PackageBuildInput,
        source::{
            CheckedModule, analysis::SourceAnalysis, analysis_error, is_foundation_file,
            is_foundation_package, units::LibraryContext,
        },
        source_providers::ProviderSelection,
    },
    error::EmbeddingError,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_compiler::source::COMPILER_FINGERPRINT;
use kagari_exec::source::MAX_SOURCE_BYTES;
use kagari_sema::{
    analysis::inputs::AnalysisInputs,
    db::{ProjectView, SemanticReuse},
};
use kagari_source::{
    identity::FileId,
    presentation::DiagnosticSource,
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use std::{borrow::Cow, collections::BTreeSet, iter, sync::Arc};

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
    pub(super) source_providers: ProviderSelection,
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

struct DocumentInput<'a> {
    name: Cow<'a, str>,
    module: &'a ModuleIdentity,
    text: &'a str,
    foundation: bool,
}

impl CheckedInputs {
    pub(super) fn capture(
        snapshot: &ProjectView,
        root: FileId,
        provenance: Option<PackageBuildInput>,
        source_providers: ProviderSelection,
        libraries: Option<LibraryContext>,
    ) -> CompileResult<Arc<Self>> {
        let root = snapshot
            .module(root)
            .ok_or_else(|| source_error("file is absent from this source snapshot"))?;
        Ok(Arc::new(Self {
            sources: snapshot.physical_sources().clone(),
            environment: snapshot.inputs().clone(),
            semantic_reuse: snapshot.semantic_reuse(),
            source_providers,
            root: root.source().module_identity().clone(),
            provenance,
            libraries,
            edited: false,
            compiler_contract: COMPILER_FINGERPRINT,
        }))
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
            || self
                .source_providers
                .providers
                .is_generated(file.module_identity())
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
                .providers
                .owns_package(file.module_identity().package())
    }

    pub(super) fn editable_count(&self) -> usize {
        self.sources
            .files()
            .filter(|file| !self.is_foundation_document(file))
            .count()
    }

    fn documents(&self, cancel: &CancellationToken) -> CompileResult<Vec<DocumentInput<'_>>> {
        self.sources
            .files()
            .map(|file| {
                cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                // Synthetic views are derived by HIR, never replayed as physical files.
                if file.inline_range().is_some() {
                    return Err(source_error(
                        "compilation inputs contain a non-physical source view",
                    ));
                }
                Ok(DocumentInput {
                    name: Cow::Borrowed(file.name()),
                    module: file.module_identity(),
                    text: file.text(),
                    foundation: self.is_foundation_document(file),
                })
            })
            .collect()
    }

    /// Forms one complete candidate without changing this capture or acquiring packages.
    /// Replacements preserve physical module mappings; additions must name an already
    /// captured package. Duplicate normalized document targets reject atomically.
    pub(crate) fn with_edits(
        &self,
        edits: &[SourceEdit],
        cancel: &CancellationToken,
    ) -> CompileResult<Arc<Self>> {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        let mut database = self.database(cancel)?;
        let mut documents = self.documents(cancel)?;
        let mut targets = BTreeSet::new();
        let mut modified = BTreeSet::new();
        for edit in edits {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            let name = match edit {
                #[cfg(test)]
                SourceEdit::Document { file, text } => {
                    let index = self
                        .sources
                        .files()
                        .position(|source| source.id() == *file)
                        .ok_or_else(|| source_error("foreign captured document"))?;
                    if !modified.insert(index) {
                        return Err(source_error("duplicate physical source edit"));
                    }
                    documents[index].replace(text)?;
                    continue;
                }
                SourceEdit::Replace { name, .. } => name,
                #[cfg(test)]
                SourceEdit::Add { name, .. } => name,
            };
            let key = database.source_name(name)?;
            if !targets.insert(key.clone()) {
                return Err(source_error(format!(
                    "duplicate physical source edit: {name}"
                )));
            }
            let matches = documents
                .iter()
                .enumerate()
                .filter_map(|(index, document)| {
                    if cancel.check().is_err() {
                        return Some(Err(EmbeddingError::Cancelled));
                    }
                    match database.source_name(&document.name) {
                        Ok(name) if name == key => Some(Ok(index)),
                        Ok(_) => None,
                        Err(error) => Some(Err(error.into())),
                    }
                })
                .collect::<CompileResult<Vec<_>>>()?;
            if matches.len() > 1 {
                return Err(source_error(format!("ambiguous captured document: {name}")));
            }
            if let Some(index) = matches.first()
                && !modified.insert(*index)
            {
                return Err(source_error("duplicate physical source edit"));
            }
            let existing = matches.first().map(|index| &mut documents[*index]);
            match (edit, existing) {
                #[cfg(test)]
                (SourceEdit::Document { .. }, _) => {
                    unreachable!("resolved documents handled above")
                }
                (SourceEdit::Replace { text, .. }, Some(document)) => document.replace(text)?,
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
                    if is_foundation_package(module.package()) {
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
                    documents.push(DocumentInput {
                        name: Cow::Owned(key),
                        module,
                        text,
                        foundation: false,
                    });
                }
            }
        }
        let documents = capture_documents(documents, cancel)?;
        let foundation = self
            .sources
            .files()
            .filter(|file| self.is_foundation_document(file));
        let sources = database
            .replace_captured(documents, self.sources.packages().clone(), cancel)?
            .include_files(foundation.cloned(), cancel)?;
        Ok(Arc::new(Self {
            sources,
            environment: self.environment.clone(),
            semantic_reuse: self.semantic_reuse.clone(),
            source_providers: self.source_providers.clone(),
            root: self.root.clone(),
            provenance: self.provenance.clone(),
            libraries: self.libraries.clone(),
            edited: self.edited || !edits.is_empty(),
            compiler_contract: self.compiler_contract,
        }))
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
        self.source_providers.validate(&self.sources, cancel)?;
        let mut database = self.environment.database()?;
        database.set_semantic_reuse(&self.semantic_reuse);
        let snapshot = database
            .snapshot(self.sources.clone(), cancel)
            .map_err(analysis_error)?;
        let root = snapshot
            .modules()
            .find(|file| file.source().module_identity() == &self.root)
            .ok_or_else(|| source_error(format!("captured root is absent: {}", self.root)))?
            .source()
            .id();
        Ok(SourceAnalysis {
            snapshot,
            root,
            inputs: self.clone(),
        })
    }
}

impl<'a> DocumentInput<'a> {
    fn replace(&mut self, text: &'a str) -> CompileResult<()> {
        if self.foundation {
            return Err(source_error(format!(
                "cannot replace packaged foundation document: {}",
                self.name
            )));
        }
        self.text = text;
        Ok(())
    }
}

/// Validate final text sizes before copying candidate text, including unchanged documents.
/// Source-package verification separately accounts for its metadata overhead.
fn capture_documents(
    documents: Vec<DocumentInput<'_>>,
    cancel: &CancellationToken,
) -> CompileResult<Vec<CapturedSource>> {
    let mut budget = SourceTextBudget::default();
    for document in &documents {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        budget.add_document(document.text.len())?;
    }
    documents
        .into_iter()
        .filter(|document| !document.foundation)
        .enumerate()
        .map(|(index, document)| {
            cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
            Ok(CapturedSource {
                // Display origins can coincide across packages; keys must not collapse them.
                key: format!("capsule://document/{index}"),
                display_name: copy_source_text(&document.name, cancel)?,
                module: document.module.clone(),
                text: copy_source_text(document.text, cancel)?,
            })
        })
        .collect()
}

/// A preallocation check using the existing retained-source limit, not another quota.
#[derive(Default)]
pub(crate) struct SourceTextBudget {
    bytes: usize,
}

impl SourceTextBudget {
    pub(crate) fn add_document(&mut self, bytes: usize) -> CompileResult<()> {
        let total = self
            .bytes
            .checked_add(bytes)
            .filter(|total| bytes <= MAX_SOURCE_BYTES && *total <= MAX_SOURCE_BYTES)
            .ok_or_else(source_size_error)?;
        self.bytes = total;
        Ok(())
    }
}

/// Compute the complete result, not an order-dependent intermediate edit size.
pub(crate) fn replaced_source_len(
    original: usize,
    removed: usize,
    inserted: usize,
) -> CompileResult<usize> {
    original
        .checked_sub(removed)
        .and_then(|bytes| bytes.checked_add(inserted))
        .filter(|bytes| *bytes <= MAX_SOURCE_BYTES)
        .ok_or_else(source_size_error)
}

fn source_size_error() -> EmbeddingError {
    source_error("resulting source exceeds 64 MiB of retained source UTF-8")
}

pub(crate) fn source_text_buffer(
    bytes: usize,
    cancel: &CancellationToken,
) -> CompileResult<String> {
    cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
    let bytes = replaced_source_len(bytes, 0, 0)?;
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
    fn resulting_source_size_preflight_counts_retained_replacements_and_additions() {
        const MIB: usize = 1024 * 1024;
        // Replacement bytes alone fit; the retained comments make the result too big.
        assert!(replaced_source_len(40 * MIB + 10, 10, 32 * MIB).is_err());
        assert_eq!(
            replaced_source_len(40 * MIB + 10, 10, 24 * MIB).unwrap(),
            MAX_SOURCE_BYTES
        );
        assert_eq!(
            replaced_source_len(MAX_SOURCE_BYTES, MAX_SOURCE_BYTES, "π🦀".len()).unwrap(),
            6
        );
        assert!(replaced_source_len(1, 2, 0).is_err());
        assert!(replaced_source_len(usize::MAX, 0, 1).is_err());
        assert!(replaced_source_len(MAX_SOURCE_BYTES, 0, 1).is_err());
        assert!(source_text_buffer(MAX_SOURCE_BYTES + 1, &CancellationToken::default()).is_err());

        let mut budget = SourceTextBudget::default();
        budget.add_document(40 * MIB).unwrap(); // Retained, unedited physical document.
        budget.add_document(24 * MIB).unwrap(); // Whole-file replacement or added file.
        assert!(budget.add_document(1).is_err());
        assert!(
            SourceTextBudget::default()
                .add_document(MAX_SOURCE_BYTES + 1)
                .is_err()
        );
        assert!(budget.add_document(usize::MAX).is_err());
        assert_eq!(
            budget.bytes, MAX_SOURCE_BYTES,
            "rejection must not advance accounting"
        );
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
            max_steps: 1234,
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
        let (snapshot, providers) = session
            .analyze_inputs(
                session.source_snapshot(),
                false,
                Default::default(),
                &cancel,
            )
            .unwrap();
        let analysis = SourceAnalysis::capture(snapshot, file, None, providers, None).unwrap();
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
                &[SourceEdit::Replace {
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
                capsule.with_edits(&[edit], &cancel),
                Err(EmbeddingError::Source { message }) if message.contains(expected)
            ));
        }
        for text in ["pub fn answer() -> i32 { true }", "pub fn answer( {"] {
            let invalid = capsule
                .with_edits(
                    &[SourceEdit::Replace {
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
                capsule.with_edits(&edits, &cancel),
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
                &[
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
                &[SourceEdit::Document {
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
                &[SourceEdit::Document {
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
                &[SourceEdit::Replace {
                    name: "src/lib.kgr".into(),
                    text: String::new()
                }],
                &cancel
            ),
            Err(EmbeddingError::Source { .. })
        ));
    }
}
