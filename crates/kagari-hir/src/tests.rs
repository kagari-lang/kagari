pub(crate) mod cancellation;
pub(crate) mod common;
mod local_functions;
mod lower;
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

pub(crate) mod native;

use crate::{
    AnalysisResult, AnalyzedModule,
    analysis::{AnalysisDatabase, error::AnalysisError},
    tests::{standard::standard_modules, standard_sources::StandardSources},
};
use kagari_common::identity::metadata::DefinitionMetadata;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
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

/// Legacy setup for callers still using structured records or per-module import scopes.
pub(crate) fn test_analysis() -> AnalysisDatabase {
    let mut database = AnalysisDatabase::default();
    database.set_native_modules(standard_modules());
    database
}

mod language_contracts;

/// Legacy input for tests that still exercise structured records or mix them with stdlib.
pub(crate) mod standard {
    use kagari_bytecode::artifact::KbcArtifact;
    use kagari_common::identity::{map::DefinitionContext, metadata::DefinitionMetadata};
    use kagari_runtime::native::catalog::DeclarationCatalog;
    use kagari_stdlib::{StandardLibrary, declarations::StandardDeclarations};
    use kagari_types::declaration::module::ModuleDecl;
    use std::sync::{Arc, LazyLock};

    pub(crate) fn standard_modules() -> Vec<Arc<DefinitionMetadata<ModuleDecl>>> {
        static STANDARD: LazyLock<StandardDeclarations> = LazyLock::new(|| {
            // Regenerate with `cargo run -p kagari-compiler --example export_core_fixture -- crates/kagari-hir/tests/support/core.kbc`.
            let context = DefinitionContext::new().unwrap();
            let cancel = Default::default();
            let program = KbcArtifact::from_bytes(include_bytes!("../tests/support/core.kbc"))
                .unwrap()
                .import_into(&context, &cancel)
                .unwrap()
                .into_records()
                .into_verified(&Default::default(), &context, &cancel)
                .unwrap()
                .into_bytecode();
            let owners = program
                .program()
                .modules
                .iter()
                .map(|module| &module.identity);
            let seed = DeclarationCatalog::default()
                .with_verified_modules(&program, owners)
                .unwrap();
            StandardLibrary::new(&seed).unwrap().declarations().clone()
        });
        STANDARD.declarations().to_vec()
    }
}

// Shared declaration-only preparation also serves analyzer tests; it has no HIR dependencies.
#[path = "../tests/support/native.rs"]
pub(crate) mod native_fixture;
