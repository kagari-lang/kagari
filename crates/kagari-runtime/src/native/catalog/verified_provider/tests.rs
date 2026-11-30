use crate::{
    error::RuntimeErrorKind,
    interpreter_tests::common::round_trip_bytecode,
    native::{
        assembly::authoring::PendingBinding,
        binding::{Codec, NativeBinding},
        catalog::DeclarationCatalog,
        installation::{
            NativeInstallation,
            source::{NativeStorageRegistrations, SourceRegistrations},
        },
        storage::NativeStorage,
    },
    test_support::bytecode::load_bytecode,
    value::view::ValueView,
};
use kagari_bytecode::program::verified::VerifiedBytecodeProgram;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, DefinitionPath, DefinitionPathSegment, ModuleIdentity,
        metadata::DefinitionMetadata,
    },
};
use kagari_compiler::{bytecode::lower_program_to_bytecode, source::program::lower_program_to_mir};
use kagari_hir::{
    analysis::AnalysisDatabase,
    compile_input::{program::CheckedCompilation, provider::project_provider_modules},
};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    callable::CallableImplementation,
    declaration::{NativeDeclaration, TypeDeclaration, TypeDefKind, executable::ExecutableModule},
};

const SOURCE: &str = include_str!("../../../../tests/fixtures/native/verified-provider.kgr");

#[test]
fn verified_provider_projection_seals_only_selected_authored_targets() {
    let cancel = CancellationToken::default();
    let program = compile(&cancel);
    let root = &program.program().modules[program.program().root.index()].identity;
    let owner = child_module(root, "provider");
    let foreign = child_module(root, "unrelated");
    let missing = child_module(root, "missing");
    for (owners, reason) in [
        ([&owner, &missing], "missing verified provider module"),
        ([&owner, &owner], "repeated verified provider module"),
    ] {
        let error = DeclarationCatalog::from_verified_provider_modules(&program, owners, &cancel)
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(error.to_string().contains(reason), "{error}");
    }
    assert!(
        program
            .definitions()
            .lookup(&path(&foreign, &[(DefinitionKind::Function, "answer", 0)]))
            .is_some()
    );
    let (catalog, targets) =
        DeclarationCatalog::from_verified_provider_modules(&program, [&owner], &cancel).unwrap();
    assert!(catalog.named_type(&foreign, "Foreign").is_err());
    assert_eq!(targets.len(), 4);
    assert!(targets.keys().all(|path| path.module == owner));
    assert!(
        catalog
            .trait_reference(&path(&owner, &[(DefinitionKind::Trait, "Read", 0)]))
            .is_ok()
    );
    let inherited = path(
        &owner,
        &[
            (DefinitionKind::Impl, "", 0),
            (DefinitionKind::Method, "read", 0),
        ],
    );
    let placement = program.definitions().lookup(&inherited).unwrap();
    assert!(
        program
            .program()
            .modules
            .iter()
            .find(|module| module.identity == owner)
            .unwrap()
            .native_declarations
            .iter()
            .any(|declaration| declaration.declaration == placement)
    );

    assert!(!targets.contains_key(&inherited));

    // Admission checks Native declarations across the whole image. To load it,
    // explicitly select and seal the sibling as well.
    let (catalog, mut targets) =
        DeclarationCatalog::from_verified_provider_modules(&program, [&owner, &foreign], &cancel)
            .unwrap();
    let expected = [
        (
            path(&owner, &[(DefinitionKind::Function, "answer", 0)]),
            0,
            2,
        ),
        (
            path(&foreign, &[(DefinitionKind::Function, "answer", 0)]),
            0,
            99,
        ),
        (
            path(
                &owner,
                &[
                    (DefinitionKind::Trait, "Read", 0),
                    (DefinitionKind::Method, "read", 0),
                ],
            ),
            1,
            10,
        ),
        (
            path(
                &owner,
                &[
                    (DefinitionKind::Impl, "", 1),
                    (DefinitionKind::Method, "read", 0),
                ],
            ),
            1,
            20,
        ),
        (
            path(
                &owner,
                &[
                    (DefinitionKind::Impl, "", 2),
                    (DefinitionKind::Method, "raw", 0),
                ],
            ),
            1,
            30,
        ),
    ];
    let bindings = expected.map(|(path, arity, value)| {
        let metadata = targets
            .remove(&path)
            .unwrap_or_else(|| panic!("missing {path:?}"));
        let id = metadata.records().declaration;
        assert_eq!(metadata.definitions().lookup(&path), Some(id));
        assert_eq!(program.definitions().lookup(&path), Some(id));
        assert_ne!(catalog.definitions().lookup(&path).unwrap(), id);
        (
            metadata,
            PendingBinding::implementation(NativeBinding::new(
                vec![Codec::Value; arity],
                Codec::Value,
                move |_| Ok(ValueView::from(value)),
            )),
        )
    });
    assert!(targets.is_empty(), "unexpected targets: {targets:?}");

    let storage = catalog.named_type(&owner, "State").unwrap();
    let installation = NativeInstallation::prepare_checked_source(
        &[],
        catalog,
        bindings,
        SourceRegistrations {
            storage: NativeStorageRegistrations {
                types: vec![(storage, NativeStorage::data::<i32>())],
            },
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    let [provider, unrelated] = installation.executable_modules().as_ref() else {
        panic!("both selected providers should supply evidence")
    };
    assert_eq!(provider.records().identity, owner);
    assert_eq!(provider.records().native_storage.len(), 1);
    assert_eq!(provider.records().native_declarations.len(), 4);
    assert_eq!(unrelated.records().identity, foreign);
    assert_eq!(unrelated.records().native_declarations.len(), 1);
    let mut runtime = installation.runtime(Default::default());
    let loaded =
        load_bytecode(&mut runtime, "verified-provider", program.into_unverified()).unwrap();
    let result = runtime
        .execute(&loaded, "main", &[], &Default::default())
        .unwrap();
    assert_eq!(result.return_value.as_i32(), Some(62));
}

fn compile(cancel: &CancellationToken) -> VerifiedBytecodeProgram {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("verified-provider.kgr", SOURCE.into(), SourceLayer::Base)
        .unwrap();
    let input = sources.snapshot();
    let mut analysis = AnalysisDatabase::default();
    let signatures = analysis.signatures(input.clone(), cancel).unwrap();
    let snapshot = analysis.snapshot(input, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let files = checked
        .modules()
        .iter()
        .filter(|module| {
            let path = module.lowered.source.module_identity().path.as_slice();
            path == ["provider"] || path == ["unrelated"]
        })
        .map(|module| module.lowered.source.id());
    let providers = project_provider_modules(&signatures, files, cancel).unwrap();
    assert_eq!(providers.len(), 2);
    // Compilation needs callback-free evidence; the installation under test is
    // independently reconstructed from the decoded product and not from these records.
    let evidence = providers
        .into_iter()
        .map(|module| {
            let definitions = module.definitions;
            let root = definitions.lookup_root(&module.identity).unwrap();
            let handle = definitions.lookup_module(&module.identity).unwrap();
            let records = ExecutableModule {
                identity: module.identity,
                native_declarations: module
                    .native_signatures
                    .into_iter()
                    .map(|function| {
                        let CallableImplementation::Native(declaration) = function.implementation
                        else {
                            panic!("expected Native signature")
                        };
                        NativeDeclaration {
                            declaration,
                            function,
                            path_operation: None,
                            concrete_result: None,
                            callable_requirements: vec![],
                        }
                    })
                    .collect(),
                native_storage: module
                    .types
                    .into_iter()
                    .filter(|ty| matches!(ty.kind, TypeDefKind::NativeStorage(_)))
                    .map(|definition| TypeDeclaration {
                        declaration: definitions
                            .lookup_child(
                                root,
                                definition.kind.definition_kind(),
                                &definition.name,
                                0,
                            )
                            .unwrap(),
                        definition,
                    })
                    .collect(),
                host_schemas: vec![],
                host_paths: vec![],
            };
            (
                handle,
                DefinitionMetadata::checked(definitions.clone(), records, cancel).unwrap(),
            )
        })
        .collect::<Vec<_>>();
    let evidence = evidence
        .iter()
        .map(|(handle, records)| (*handle, records))
        .collect::<Vec<_>>();
    let admitted =
        CheckedCompilation::from_program_with_provider_evidence(&checked, &evidence, cancel)
            .unwrap();
    let mir = lower_program_to_mir(&admitted, &Default::default()).unwrap();
    let program = lower_program_to_bytecode(&mir, cancel).unwrap();
    VerifiedBytecodeProgram::from_metadata(round_trip_bytecode(program.into_unverified()), cancel)
        .unwrap()
}

fn child_module(parent: &ModuleIdentity, child: &str) -> ModuleIdentity {
    let mut module = parent.clone();
    module.path.push(child.into());
    module
}

fn path(owner: &ModuleIdentity, segments: &[(DefinitionKind, &str, u32)]) -> DefinitionPath {
    DefinitionPath {
        module: owner.clone(),
        path: segments
            .iter()
            .map(|&(kind, name, occurrence)| DefinitionPathSegment {
                kind,
                name: name.into(),
                occurrence,
            })
            .collect(),
    }
}
