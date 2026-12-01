//! Ordinary source captures paired with independently verified standard provider evidence.

use super::{io, namespaces, portable, source};
use kagari_bytecode::program::verified::VerifiedBytecodeProgram;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, metadata::DefinitionMetadata},
};
use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{lower::instances::MirLoweringOptions, program::lower_program_to_mir},
};
use kagari_core_source::include_foundation;
use kagari_hir::{analysis::AnalysisDatabase, compile_input::program::CheckedCompilation};
use kagari_runtime::native::{installation::NativeInstallation, module::NativeModule};
use kagari_source::{
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, ImportDefaults, SourceDatabase, SourceSnapshot},
};
use kagari_std_source::LIBRARY;
use kagari_types::declaration::{TypeDeclaration, TypeDefKind, executable::ExecutableModule};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

pub(crate) type Provider<'a> = (&'a NativeModule, &'a str);

pub(crate) static STANDARD: LazyLock<NativeInstallation> =
    LazyLock::new(|| portable::installation(None, &Default::default()).unwrap());

pub(crate) fn capture(
    name: &str,
    text: &str,
    output: bool,
    providers: &[Provider<'_>],
) -> (SourceSnapshot, FileId) {
    let (input, root) = capture_authored(name, text, output, providers);
    (
        include_foundation(input, &Default::default()).unwrap(),
        root,
    )
}

// Tests that add a package must do so before projecting foundation imports.
pub(crate) fn capture_authored(
    name: &str,
    text: &str,
    output: bool,
    providers: &[Provider<'_>],
) -> (SourceSnapshot, FileId) {
    let output = output.then(|| source::output(io::bindings(|_, _, _| Ok(()))));
    let modules = source::modules().into_iter().chain(output);
    let mut packages = BTreeMap::new();
    let mut documents: Vec<_> = modules
        .map(|module| {
            packages.entry(module.identity.package.clone()).or_default();
            let name = format!(
                "{}.kgr",
                namespaces::source_module(&module.identity).replace("::", "/")
            );
            CapturedSource {
                key: name.clone(),
                display_name: name,
                module: module.identity,
                text: module.text.into(),
            }
        })
        .collect();
    let client = ModuleIdentity::single_file(name);
    // The fixture batch permits lookup of its named packages. As in ordinary source,
    // a package participates only once the client or provider references it.
    let custom: BTreeSet<_> = providers
        .iter()
        .map(|(module, _)| &module.declaration().identity.package)
        .collect();
    let importers = custom.iter().copied().chain([&client.package]);
    for package in importers.clone() {
        let scope: &mut PackageScope = packages.entry(package.clone()).or_default();
        for &dependency in &custom {
            if dependency != package
                && dependency.0 != "kagari-core"
                && dependency.0 != "kagari-alloc"
            {
                scope
                    .dependency_aliases
                    .insert(dependency.0.clone(), dependency.clone());
            }
        }
    }
    for &(provider, text) in providers {
        let module = provider.declaration().identity.clone();
        let name = format!(
            "providers/{}.kgr",
            namespaces::source_module(&module).replace("::", "/")
        );
        documents.push(CapturedSource {
            key: name.clone(),
            display_name: name,
            module,
            text: text.into(),
        });
    }
    documents.push(CapturedSource {
        key: name.into(),
        display_name: name.into(),
        module: client.clone(),
        text: text.into(),
    });
    let packages = PackageEnvironment::from_projection(packages).unwrap();

    let input = SourceDatabase::default()
        .replace_captured(documents, packages, &Default::default())
        .unwrap();
    let input = input
        .assemble(
            [],
            &BTreeMap::new(),
            [ImportDefaults {
                importers: &importers.cloned().collect(),
                aliases: &LIBRARY.aliases(),
                prelude: LIBRARY.offered_preludes().next().as_ref(),
            }],
            &Default::default(),
        )
        .unwrap();
    let root = input.module(&client).unwrap().id();
    (input, root)
}

pub(crate) fn compile(
    name: &str,
    text: &str,
    output: bool,
    options: &MirLoweringOptions,
) -> VerifiedBytecodeProgram {
    compile_with(name, text, output, &[], options)
}

pub(crate) fn compile_with(
    name: &str,
    text: &str,
    output: bool,
    providers: &[Provider<'_>],
    options: &MirLoweringOptions,
) -> VerifiedBytecodeProgram {
    static WITH_OUTPUT: LazyLock<NativeInstallation> = LazyLock::new(|| {
        portable::installation(Some(io::bindings(|_, _, _| Ok(()))), &Default::default()).unwrap()
    });
    let installation = if output { &*WITH_OUTPUT } else { &*STANDARD };
    let cancel = CancellationToken::default();
    let (input, root) = capture(name, text, output, providers);
    compile_capture(input, root, installation, providers, options, &cancel)
}

pub(crate) fn compile_capture(
    input: SourceSnapshot,
    root: FileId,
    installation: &NativeInstallation,
    providers: &[Provider<'_>],
    options: &MirLoweringOptions,
    cancel: &CancellationToken,
) -> VerifiedBytecodeProgram {
    let name = input.file(root).unwrap().name().to_owned();
    let snapshot = AnalysisDatabase::default().snapshot(input, cancel).unwrap();
    let checked = snapshot
        .check_program(root, cancel)
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    let custom: Vec<_> = providers
        .iter()
        .map(|(module, _)| registered_evidence(module, cancel))
        .collect();
    let mut evidence = Vec::new();
    for record in installation.executable_modules().iter().chain(&custom) {
        let owner = &record.records().identity;
        if let Some(module) = checked
            .modules()
            .iter()
            .find(|module| module.lowered.source.module_identity() == owner)
        {
            evidence.push((module.definitions().lookup_module(owner).unwrap(), record));
        }
    }
    let compilation =
        CheckedCompilation::from_program_with_provider_evidence(&checked, &evidence, cancel)
            .unwrap();
    let mir = lower_program_to_mir(&compilation, options).unwrap();
    lower_program_to_bytecode(&mir, &Default::default()).unwrap()
}

fn registered_evidence(
    module: &NativeModule,
    cancel: &CancellationToken,
) -> DefinitionMetadata<ExecutableModule> {
    let declarations = module.declaration();
    let definitions = module.definitions();
    let mut evidence = ExecutableModule {
        identity: declarations.identity.clone(),
        native_declarations: declarations.native_declarations(definitions).unwrap(),
        native_storage: vec![],
        host_schemas: vec![],
        host_paths: declarations.paths.clone(),
    };
    for ty in &declarations.types {
        let target = match ty.kind {
            TypeDefKind::Host(_) => &mut evidence.host_schemas,
            TypeDefKind::NativeStorage(_) => &mut evidence.native_storage,
            _ => continue,
        };
        target.push(TypeDeclaration {
            declaration: declarations
                .definition(ty.kind.definition_kind(), &ty.name, definitions)
                .unwrap(),
            definition: ty.clone(),
        });
    }
    DefinitionMetadata::checked(definitions.clone(), evidence, cancel).unwrap()
}
