use kagari_common::identity::{
    ModuleIdentity, metadata::DefinitionMetadata, scoped::DefinitionReferences,
    table::DefinitionTable,
};
use kagari_hir::{
    analysis::signatures::SignatureSnapshot, compile_input::provider::project_provider_modules,
};
use kagari_runtime::{
    host::{DynamicPathArgument, HostError, HostObjectId, HostPathAdapter, PreparedHostPathWrite},
    native::catalog::{DeclarationCatalog, source::CheckedSourceModule},
    value::view::ValueView,
};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use std::sync::{Arc, Mutex};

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
    signatures: &SignatureSnapshot,
    files: impl IntoIterator<Item = FileId>,
) -> DeclarationCatalog {
    let cancel = Default::default();
    let providers = project_provider_modules(signatures, files, &cancel).unwrap();
    DeclarationCatalog::from_checked_source(
        providers.into_iter().map(|provider| CheckedSourceModule {
            identity: provider.identity,
            definitions: provider.definitions,
            types: provider.types,
            traits: provider.traits,
            implementations: provider.implementations,
            native_signatures: provider.native_signatures,
        }),
        &cancel,
    )
    .unwrap()
}

/// Independent Rust backing store for the scalar field and index adapters.
pub(crate) fn i32_path(indexed: bool) -> HostPathAdapter {
    const CELLS: usize = 4;
    let cells = Arc::new(Mutex::new([[0i32; CELLS]; CELLS]));
    let read = cells.clone();
    let coordinate = move |root: HostObjectId, args: &[DynamicPathArgument<ValueView<'_>>]| {
        let column = match args {
            [] if !indexed => Some(0),
            [index] if indexed => index.value.as_u64(),
            _ => None,
        }
        .ok_or_else(|| HostError::new("unexpected path arguments"))?;
        if root.0 >= CELLS as u64 || column >= CELLS as u64 {
            return Err(HostError::new("fixture path is out of bounds"));
        }
        Ok((root.0 as usize, column as usize))
    };
    HostPathAdapter::new()
        .with_read(move |_, path| {
            let (row, column) = coordinate(path.root.object_id(), path.dynamic_args.as_slice())?;
            Ok(ValueView::from(read.lock().unwrap()[row][column]))
        })
        .with_prepare_write(move |_, path, change| {
            let (row, column) = coordinate(path.root.object_id(), path.dynamic_args.as_slice())?;
            let next = change
                .new_value
                .as_i32()
                .ok_or_else(|| HostError::new("expected i32 result"))?;
            let cells = cells.clone();
            Ok(PreparedHostPathWrite::new(move || {
                cells.lock().unwrap()[row][column] = next;
            }))
        })
}

pub(crate) fn scoped<T: DefinitionReferences>(
    definitions: &DefinitionTable,
    records: T,
) -> DefinitionMetadata<T> {
    DefinitionMetadata::checked(definitions.clone(), records, &Default::default()).unwrap()
}
