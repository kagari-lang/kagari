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
        DefinitionKind, ModuleIdentity,
        definition::{DefinitionId, DefinitionSegment},
    },
};
use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{admission::CheckedCompilation, program::lower_program_to_mir},
};
use kagari_contract::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation, executable::ExecutableModule, native::NativeStorageLayout,
};
use kagari_hir::{analysis::AnalysisDatabase, compile_input::provider::project_provider_modules};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::declaration::TypeKind;

const SOURCE: &str = include_str!("../../../../tests/fixtures/native/verified-provider.kgr");

#[test]
fn verified_provider_projection_seals_only_selected_authored_targets() {
    let cancel = CancellationToken::default();
    let program = compile(&cancel);
    let root = &program.program().modules[program.program().root.index()].identity;
    let owner = root.child("provider").unwrap();
    let foreign = root.child("unrelated").unwrap();
    let missing = root.child("missing").unwrap();
    for (owners, reason) in [
        ([&owner, &missing], "missing verified provider module"),
        ([&owner, &owner], "repeated verified provider module"),
    ] {
        let error = DeclarationCatalog::from_verified_provider_modules(&program, owners, &cancel)
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(error.to_string().contains(reason), "{error}");
    }
    let foreign_function = path(&foreign, &[(DefinitionKind::Function, "answer", 0)]);
    assert!(program.program().modules.iter().any(|module| {
        module
            .native_declarations
            .iter()
            .any(|declaration| declaration.declaration == foreign_function)
    }));
    let (catalog, targets) =
        DeclarationCatalog::from_verified_provider_modules(&program, [&owner], &cancel).unwrap();
    assert!(catalog.checked_named_type(&foreign, "Foreign").is_err());
    assert_eq!(targets.len(), 4);
    assert!(targets.keys().all(|name| name.module() == &owner));
    assert!(
        catalog
            .checked_trait_reference(&path(&owner, &[(DefinitionKind::Trait, "Read", 0)]))
            .is_ok()
    );
    let inherited = path(
        &owner,
        &[
            (DefinitionKind::Impl, "", 0),
            (DefinitionKind::Method, "read", 0),
        ],
    );
    let placement = inherited.clone();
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
        assert_eq!(metadata.declaration, path);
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

    let storage = catalog.checked_named_type(&owner, "State").unwrap();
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
    assert_eq!(provider.identity, owner);
    assert_eq!(provider.native_storage.len(), 1);
    assert_eq!(provider.native_declarations.len(), 4);
    assert_eq!(unrelated.identity, foreign);
    assert_eq!(unrelated.native_declarations.len(), 1);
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
            let owner = module.lowered.source.module_identity();
            owner.path_eq(&["provider"]) || owner.path_eq(&["unrelated"])
        })
        .map(|module| module.lowered.source.id());
    let providers = project_provider_modules(&signatures, files, cancel).unwrap();
    assert_eq!(providers.len(), 2);
    // Compilation needs callback-free evidence; the installation under test is
    // independently reconstructed from the decoded product and not from these records.
    let evidence = providers
        .into_iter()
        .map(|module| {
            let root = DefinitionId::root(module.identity.clone()).unwrap();
            ExecutableModule {
                identity: module.identity,
                native_declarations: module
                    .native_signatures
                    .into_iter()
                    .map(|(declaration, header)| NativeDeclaration {
                        declaration: declaration.clone(),
                        function: FnDecl {
                            signature: header.signature,
                            implementation: CallableImplementation::Native(declaration),
                            host_policy: None,
                            method_policy: Default::default(),
                        },
                        path_operation: None,
                        concrete_result: None,
                        callable_requirements: vec![],
                    })
                    .collect(),
                native_storage: module
                    .types
                    .into_iter()
                    .filter(|ty| ty.kind == TypeKind::NativeStorage)
                    .map(|header| {
                        let declaration = root
                            .child(DefinitionKind::NativeType, &header.name, 0)
                            .unwrap();
                        assert!(header.fields.is_empty());
                        TypeDeclaration {
                            definition: TypeDef {
                                name: header.name,
                                kind: TypeDefKind::NativeStorage(
                                    NativeStorageLayout::from_definition(&declaration),
                                ),
                                generic_params: header.generic_params,
                                bounds: header.bounds,
                                fields: vec![],
                                variants: header.variants,
                            },
                            declaration,
                        }
                    })
                    .collect(),
                host_schemas: vec![],
                host_paths: vec![],
            }
        })
        .collect::<Vec<_>>();
    let evidence = evidence
        .iter()
        .map(|records| (&records.identity, records))
        .collect::<Vec<_>>();
    let admitted =
        CheckedCompilation::from_program_with_provider_evidence(&checked, &evidence, cancel)
            .unwrap();
    let mir = lower_program_to_mir(&admitted, &Default::default()).unwrap();
    let program = lower_program_to_bytecode(&mir, cancel).unwrap();
    VerifiedBytecodeProgram::new(round_trip_bytecode(program.into_unverified()), cancel).unwrap()
}

fn path(owner: &ModuleIdentity, segments: &[(DefinitionKind, &str, u32)]) -> DefinitionId {
    DefinitionId::from_segments(
        owner.clone(),
        segments
            .iter()
            .map(|&(kind, name, occurrence)| DefinitionSegment {
                kind,
                name,
                occurrence,
            }),
    )
    .unwrap()
}
