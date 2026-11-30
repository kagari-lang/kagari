//! Fixed source fixtures paired with independently registered Runtime contracts.
use kagari_bytecode::program::verified::VerifiedBytecodeProgram;
use kagari_common::identity::{ModuleIdentity, PackageId, metadata::DefinitionMetadata};
use kagari_compiler::{bytecode::lower_program_to_bytecode, source::program::lower_program_to_mir};
use kagari_hir::{
    analysis::AnalysisDatabase, compile_input::program::CheckedCompilation, program::CheckedProgram,
};
use kagari_package::library::include_foundation;
use kagari_runtime::native::module::NativeModule;
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use kagari_types::declaration::{TypeDeclaration, TypeDefKind, executable::ExecutableModule};
use std::collections::BTreeMap;

pub(crate) type ProviderSource<'a> = (&'a NativeModule, &'a str);

/// Capture authored text with direct dependency aliases. Nothing is rendered from registration.
pub(crate) fn input(
    sources: &mut SourceDatabase,
    name: &str,
    text: &str,
    providers: &[ProviderSource<'_>],
) -> (SourceSnapshot, FileId) {
    let root = sources.set(name, text.into(), SourceLayer::Base).unwrap();
    let client = sources
        .snapshot()
        .file(root)
        .unwrap()
        .module_identity()
        .package
        .clone();
    let mut client_scope = PackageScope::default();
    let mut scopes = BTreeMap::new();
    for &(provider, source) in providers {
        let owner = &provider.declaration().identity;
        let mut name = format!("providers/{}", owner.package.0);
        for segment in &owner.path {
            name.push('/');
            name.push_str(segment);
        }
        name.push_str(".kgr");
        sources.bind_module(&name, owner.clone()).unwrap();
        sources
            .set(&name, source.into(), SourceLayer::Base)
            .unwrap();
        // The bundled core package already has an intrinsic alias. This fixture
        // only adds a sibling module to test scalar inherent-method ownership.
        if owner.package != client && owner.package.0 != "kagari-core" {
            client_scope
                .dependency_aliases
                .insert(owner.package.0.clone(), owner.package.clone());
        }
        scopes.insert(owner.package.clone(), PackageScope::default());
    }
    scopes.insert(client, client_scope);
    let packages = PackageEnvironment::new(scopes).unwrap();
    let source = include_foundation(
        sources.snapshot().with_packages(packages),
        &Default::default(),
    )
    .unwrap();
    (source, root)
}

/// Match the authored source against storage, schema and callable contracts independently
/// supplied by the Runtime registrations. The callbacks are installed separately by the test.
/// Trait, impl and body inputs always come from the captured text, not the registry.
pub(crate) fn admit<'a>(
    checked: &'a CheckedProgram,
    providers: &[ProviderSource<'_>],
) -> CheckedCompilation<'a> {
    let cancel = Default::default();
    let evidence = providers
        .iter()
        .map(|(provider, _)| {
            let module = provider.declaration();
            let definitions = provider.definitions();
            let mut records = ExecutableModule {
                identity: module.identity.clone(),
                native_declarations: module.native_declarations(definitions).unwrap(),
                native_storage: vec![],
                host_schemas: vec![],
                host_paths: module.paths.clone(),
            };
            for ty in &module.types {
                let target = match ty.kind {
                    TypeDefKind::Host(_) => &mut records.host_schemas,
                    TypeDefKind::NativeStorage(_) => &mut records.native_storage,
                    _ => continue,
                };
                target.push(TypeDeclaration {
                    declaration: module
                        .definition(ty.kind.definition_kind(), &ty.name, definitions)
                        .unwrap(),
                    definition: ty.clone(),
                });
            }
            let handle = checked
                .root()
                .definitions()
                .lookup_module(&module.identity)
                .unwrap();
            (
                handle,
                DefinitionMetadata::checked(definitions.clone(), records, &cancel).unwrap(),
            )
        })
        .collect::<Vec<_>>();
    let evidence = evidence
        .iter()
        .map(|(handle, records)| (*handle, records))
        .collect::<Vec<_>>();
    CheckedCompilation::from_program_with_provider_evidence(checked, &evidence, &cancel).unwrap()
}

pub(crate) fn compile(
    name: &str,
    text: &str,
    providers: &[ProviderSource<'_>],
) -> VerifiedBytecodeProgram {
    compile_in(&mut SourceDatabase::default(), name, text, providers)
}

#[allow(dead_code)] // Only unit fixtures need to author an impl in the provider package.
pub(crate) fn compile_in_package(
    name: &str,
    text: &str,
    package: &str,
    providers: &[ProviderSource<'_>],
) -> VerifiedBytecodeProgram {
    let mut sources = SourceDatabase::default();
    sources
        .bind_module(
            name,
            ModuleIdentity {
                package: PackageId(package.into()),
                path: vec![],
            },
        )
        .unwrap();
    compile_in(&mut sources, name, text, providers)
}

fn compile_in(
    sources: &mut SourceDatabase,
    name: &str,
    text: &str,
    providers: &[ProviderSource<'_>],
) -> VerifiedBytecodeProgram {
    let cancel = Default::default();
    let (input, root) = input(sources, name, text, providers);
    let checked = AnalysisDatabase::default()
        .snapshot(input, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let mir = lower_program_to_mir(&admit(&checked, providers), &Default::default()).unwrap();
    lower_program_to_bytecode(&mir, &cancel).unwrap()
}
