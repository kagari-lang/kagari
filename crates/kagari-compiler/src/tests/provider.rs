use kagari_base::identity::ModuleIdentity;
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};

pub(crate) fn document(
    sources: &mut SourceDatabase,
    uri: &str,
    owner: &ModuleIdentity,
    text: &str,
) -> FileId {
    sources.bind_module(uri, owner.clone()).unwrap();
    sources.set(uri, text.into(), SourceLayer::Base).unwrap()
}

pub(crate) fn with_dependency(
    source: SourceSnapshot,
    importer: &ModuleIdentity,
    alias: &str,
    provider: &ModuleIdentity,
) -> SourceSnapshot {
    let packages = PackageEnvironment::new(
        [
            (provider.package().clone(), PackageScope::default()),
            (
                importer.package().clone(),
                PackageScope {
                    dependency_aliases: [(alias.into(), provider.package().clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    source.with_packages(packages)
}
