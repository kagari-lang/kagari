pub(crate) mod cancellation;
pub(crate) mod common;
mod imports;
mod local_functions;
mod native;
mod patterns;
mod recovery;
mod resolver;
#[path = "../tests/support/standard.rs"]
mod standard_sources;
mod text_literals;
mod typeck;
mod ui;

// Source owns the strict schema/projection shared with syntax, without a
// production test-serialization API or an extra test-support crate.
#[path = "../../kagari-source/tests/support/diagnostics.rs"]
mod ui_diagnostics;

use crate::{
    AnalysisResult, AnalyzedModule, analysis::error::AnalysisError, db::SemanticDb,
    tests::standard_sources::StandardSources,
};
use kagari_base::identity::{ModuleIdentity, PackageId};
use kagari_core_source::include_foundation;
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase, SourceLayer, SourceSnapshot},
};
use std::sync::{Arc, LazyLock};

pub(crate) fn with_foundation_sources(source: SourceSnapshot) -> SourceSnapshot {
    include_foundation(source, &Default::default()).unwrap()
}

/// Replaces an explicitly supplied library document without changing package selection.
pub(crate) fn edit_source(
    source: &SourceSnapshot,
    original: &SourceFile,
    change: impl FnOnce(&str) -> String,
) -> (SourceSnapshot, Arc<SourceFile>) {
    let cancel = Default::default();
    let replacement = Arc::new(
        SourceFile::new_in_module(
            original.name(),
            change(original.text()),
            original.module_identity().clone(),
        )
        .unwrap(),
    );
    assert_eq!(
        source.module(original.module_identity()).unwrap().id(),
        original.id()
    );
    let source = source
        .project_modules(
            |file| (file.id() != original.id()).then(|| file.module_identity().clone()),
            source.packages().clone(),
            &cancel,
        )
        .unwrap()
        .include_files([replacement.clone()], &cancel)
        .unwrap();
    (source, replacement)
}

pub(crate) fn with_standard_sources(source: SourceSnapshot) -> SourceSnapshot {
    static STANDARD: LazyLock<StandardSources> = LazyLock::new(StandardSources::new);
    STANDARD.capture(source)
}

/// Analyzes the caller's source with the authored standard library selected.
pub(crate) fn analyze_with_standard(
    source: &SourceFile,
) -> Result<AnalysisResult<AnalyzedModule>, AnalysisError> {
    analyze_with(source, with_standard_sources)
}

/// Analyzes the caller's source with the authored foundation and no standard prelude.
pub(crate) fn analyze_with_foundation(
    source: &SourceFile,
) -> Result<AnalysisResult<AnalyzedModule>, AnalysisError> {
    analyze_with(source, with_foundation_sources)
}

fn analyze_with(
    source: &SourceFile,
    assemble: impl FnOnce(SourceSnapshot) -> SourceSnapshot,
) -> Result<AnalysisResult<AnalyzedModule>, AnalysisError> {
    let cancel = Default::default();
    let inputs = assemble(SourceSnapshot::single_file(Arc::new(source.clone())));
    let snapshot = SemanticDb::default().snapshot(inputs, &cancel)?;
    Ok(snapshot
        .module(source.id())
        .expect("requested source belongs to its snapshot")
        .analyze(&Default::default())
        .unwrap()
        .clone())
}

mod language_contracts;

/// Captures authored fixtures and importer-local package aliases without binding Native code.
pub(crate) fn authored_sources<'a>(
    documents: &mut SourceDatabase,
    files: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
    aliases: &[(&str, &str, &str)],
) -> SourceSnapshot {
    let mut scopes = std::collections::BTreeMap::new();
    let files = files
        .into_iter()
        .map(|(package, module, text)| {
            let package_id = PackageId::new(package);
            scopes
                .entry(package_id.clone())
                .or_insert_with(PackageScope::default);
            let key = format!("fixture://{package}/{module}.kgr");
            CapturedSource {
                display_name: key.clone(),
                key,
                module: ModuleIdentity::new(
                    package_id,
                    module.split("::").filter(|name| !name.is_empty()),
                )
                .unwrap(),
                text: text.into(),
            }
        })
        .collect();
    for &(importer, alias, provider) in aliases {
        scopes
            .get_mut(&PackageId::new(importer))
            .unwrap()
            .dependency_aliases
            .insert(alias.into(), PackageId::new(provider));
    }
    documents
        .replace_captured(
            files,
            PackageEnvironment::from_projection(scopes).unwrap(),
            &Default::default(),
        )
        .unwrap()
}

pub(crate) fn import_test_identity(name: &str) -> ModuleIdentity {
    ModuleIdentity::new("pkg", name.split("::")).unwrap()
}

pub(crate) fn insert_import_test_source(db: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    let path = format!("mem://{name}");
    db.bind_module(&path, import_test_identity(name)).unwrap();
    db.set(&path, text.into(), SourceLayer::Base).unwrap()
}
