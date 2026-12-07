use kagari_base::identity::ModuleIdentity;
use kagari_runtime::native::catalog::{DeclarationCatalog, source::CheckedSourceModule};
use kagari_sema::{compile_input::provider::project_provider_modules, db::ProjectView};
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

pub(crate) fn catalog(
    signatures: &ProjectView,
    files: impl IntoIterator<Item = FileId>,
) -> DeclarationCatalog {
    let cancel = Default::default();
    let providers = project_provider_modules(signatures, files, &cancel).unwrap();
    DeclarationCatalog::from_checked_source(
        providers.into_iter().map(|provider| CheckedSourceModule {
            identity: provider.identity,
            types: provider.types,
            traits: provider.traits,
            implementations: provider.implementations,
            native_signatures: provider.native_signatures,
        }),
        &cancel,
    )
    .unwrap()
}
