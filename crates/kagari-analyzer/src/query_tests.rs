//! Analyzer-owned editor contracts; semantic preparation remains explicit.

use kagari_common::identity::{
    DefinitionKind, DefinitionPath, DefinitionPathSegment, ModuleIdentity, PackageId,
};
use kagari_package::library::{include_foundation, with_standard_imports};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use kagari_stdlib::source as standard;
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

pub(crate) fn standard_documents() -> &'static [Arc<SourceFile>] {
    static DOCUMENTS: LazyLock<Vec<Arc<SourceFile>>> = LazyLock::new(|| {
        standard::modules()
            .into_iter()
            .map(|module| {
                let identity = module.identity;
                let name = format!(
                    "stdlib-test:///{}/{}.kgr",
                    identity.package.0,
                    identity.path.join("/")
                );
                Arc::new(SourceFile::new_in_module(name, module.text, identity).unwrap())
            })
            .collect()
    });
    &DOCUMENTS
}

pub(crate) fn with_foundation(source: SourceSnapshot) -> SourceSnapshot {
    include_foundation(source, &Default::default()).unwrap()
}

pub(crate) fn with_standard_sources(source: SourceSnapshot) -> SourceSnapshot {
    let mut scopes = source.packages().scopes().clone();
    for file in source.files().chain(standard_documents()) {
        scopes
            .entry(file.module_identity().package.clone())
            .or_default();
    }
    let packages = PackageEnvironment::new(scopes).unwrap();
    let packages = with_standard_imports(&packages, packages.scopes().keys().cloned()).unwrap();
    let source = source
        .include_files(standard_documents().iter().cloned(), &Default::default())
        .unwrap()
        .with_packages(packages);
    with_foundation(source)
}

pub(crate) fn fixture_module(package: &str, path: &[&str]) -> ModuleIdentity {
    ModuleIdentity {
        package: PackageId(package.into()),
        path: path.iter().map(|segment| (*segment).into()).collect(),
    }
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
                file.module_identity().package.clone(),
                PackageScope::default(),
            )
        })
        .collect();
    for &(importer, alias, target) in dependencies {
        scopes
            .get_mut(&PackageId(importer.into()))
            .unwrap()
            .dependency_aliases
            .insert(alias.into(), PackageId(target.into()));
    }
    with_foundation(source.with_packages(PackageEnvironment::from_projection(scopes).unwrap()))
}

pub(crate) fn definition_path(
    module: ModuleIdentity,
    segments: &[(DefinitionKind, &str)],
) -> DefinitionPath {
    DefinitionPath {
        module,
        path: segments
            .iter()
            .map(|&(kind, name)| DefinitionPathSegment {
                kind,
                name: name.into(),
                occurrence: 0,
            })
            .collect(),
    }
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
