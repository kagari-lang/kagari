//! Analyzer-owned editor contracts; semantic preparation remains explicit.

use kagari_base::identity::{
    DefinitionKind, ModuleIdentity, PackageId,
    definition::{DefinitionId, DefinitionSegment},
};
use kagari_core_source::{add_foundation, include_foundation};
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use kagari_std_source::{add_standard, packaged_modules};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) fn standard_documents() -> &'static [Arc<SourceFile>] {
    packaged_modules()
}

pub(crate) fn with_foundation(source: SourceSnapshot) -> SourceSnapshot {
    include_foundation(source, &Default::default()).unwrap()
}

pub(crate) fn with_standard_sources(source: SourceSnapshot) -> SourceSnapshot {
    let recipients = source.package_ids();
    let mut assembly = source.assembly();
    add_foundation(&mut assembly);
    add_standard(&mut assembly, &recipients);
    assembly.finish(&Default::default()).unwrap()
}

pub(crate) fn fixture_module(package: &str, path: &[&str]) -> ModuleIdentity {
    ModuleIdentity::new(package, path).unwrap()
}

pub(crate) fn set_fixture(
    sources: &mut SourceDatabase,
    path: &str,
    module: ModuleIdentity,
    text: &str,
) -> FileId {
    sources.bind_module(path, module).unwrap();
    sources.set(path, text.into(), SourceLayer::Base).unwrap()
}

/// Assemble a foundation-only test context with explicit package aliases.
pub(crate) fn project_packages(
    source: SourceSnapshot,
    dependencies: &[(&str, &str, &str)],
) -> SourceSnapshot {
    let mut scopes: BTreeMap<_, PackageScope> = source
        .files()
        .map(|file| {
            (
                file.module_identity().package().clone(),
                PackageScope::default(),
            )
        })
        .collect();
    for &(importer, alias, target) in dependencies {
        scopes
            .get_mut(importer)
            .unwrap()
            .dependency_aliases
            .insert(alias.into(), PackageId::new(target));
    }
    with_foundation(source.with_packages(PackageEnvironment::from_projection(scopes).unwrap()))
}

/// Keep the same physical provider when applying a proposed first import.
pub(crate) fn first_use_project() -> (FileId, impl FnMut(&str) -> (FileId, ProjectView)) {
    let mut sources = SourceDatabase::default();
    let provider = set_fixture(
        &mut sources,
        "provider",
        fixture_module("provider", &[]),
        include_str!("../tests/fixtures/lsp/completion-first-use.kgr"),
    );
    let mut db = SemanticDb::default();
    (provider, move |text| {
        let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), text);
        let view = db
            .snapshot(
                project_packages(sources.snapshot(), &[("app", "dep", "provider")]),
                &Default::default(),
            )
            .unwrap();
        (file, view)
    })
}

pub(crate) fn definition_path(
    module: ModuleIdentity,
    segments: &[(DefinitionKind, &str)],
) -> DefinitionId {
    DefinitionId::from_segments(
        module,
        segments.iter().map(|&(kind, name)| DefinitionSegment {
            kind,
            name,
            occurrence: 0,
        }),
    )
    .unwrap()
}

mod analysis_tests;
mod associated_const;
mod callable;
mod common;
mod constructor;
mod external;
mod gat;
mod generic_type_context;
mod generic_type_recovery;
mod identity;
mod imports_aggregate;
mod imports_alias;
mod imports_cache;
mod imports_provenance;
mod imports_signature;
mod imports_tests;
mod imports_types;
mod member;
mod namespace;
mod native_facade;
mod native_path;
mod patterns;
mod payload;
mod prelude;
mod scoped_identity;
mod standard_query;
mod statics;
mod trait_catalog;
mod trait_identity;
mod trait_reference;
mod type_application;
mod type_name;

pub(crate) mod native;

mod staged;
