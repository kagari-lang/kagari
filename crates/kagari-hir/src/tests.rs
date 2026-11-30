pub(crate) mod cancellation;
pub(crate) mod common;
mod local_functions;
mod lower;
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
    AnalysisResult, AnalyzedModule,
    analysis::{AnalysisDatabase, error::AnalysisError},
    tests::standard_sources::StandardSources,
};
use kagari_common::identity::{ModuleIdentity, PackageId, metadata::DefinitionMetadata};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase, SourceSnapshot},
};
use std::sync::{Arc, LazyLock};

pub(crate) fn with_standard_sources(source: SourceSnapshot) -> SourceSnapshot {
    static STANDARD: LazyLock<StandardSources> = LazyLock::new(StandardSources::new);
    STANDARD.capture(source)
}

/// Analyzes the caller's source with the authored standard library selected.
pub(crate) fn analyze_with_standard(
    source: &SourceFile,
) -> Result<AnalysisResult<AnalyzedModule>, AnalysisError> {
    let cancel = Default::default();
    let inputs = with_standard_sources(SourceSnapshot::single_file(Arc::new(source.clone())));
    let snapshot = AnalysisDatabase::default().snapshot(inputs, &cancel)?;
    snapshot
        .file(source.id())
        .expect("requested source belongs to its snapshot")
        .to_unverified(&cancel)
        .map(DefinitionMetadata::into_records)
        .map_err(AnalysisError::from)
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
            let package_id = PackageId(package.into());
            scopes
                .entry(package_id.clone())
                .or_insert_with(PackageScope::default);
            let key = format!("fixture://{package}/{module}.kgr");
            CapturedSource {
                display_name: key.clone(),
                key,
                module: ModuleIdentity {
                    package: package_id,
                    path: module
                        .split("::")
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .collect(),
                },
                text: text.into(),
            }
        })
        .collect();
    for &(importer, alias, provider) in aliases {
        scopes
            .get_mut(&PackageId(importer.into()))
            .unwrap()
            .dependency_aliases
            .insert(alias.into(), PackageId(provider.into()));
    }
    documents
        .replace_captured(
            files,
            PackageEnvironment::from_projection(scopes).unwrap(),
            &Default::default(),
        )
        .unwrap()
}
