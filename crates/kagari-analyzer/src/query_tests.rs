//! Analyzer-owned editor contracts; semantic preparation remains explicit.

use kagari_common::identity::{
    DefinitionKind, DefinitionPath, DefinitionPathSegment, ModuleIdentity, PackageId,
};
use kagari_core_source::{add_foundation, include_foundation};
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
