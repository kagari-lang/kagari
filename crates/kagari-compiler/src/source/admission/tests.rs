use super::{AdmissionError, CheckedCompilation};
use crate::{
    source::provenance::update::{FactKind, SourceBodyKind, TokenRange},
    tests::{
        common::{compilation, program_ok},
        provider::{document, with_dependency},
        standard,
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_contract::declarations::{
    FieldDef, FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    executable::ExecutableModule,
    host::{HostFieldPolicy, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess},
    path::{HostIndexSegmentDeclaration, HostPathDeclaration, HostPathSegmentDeclaration},
};
use kagari_core_source::include_foundation;
use kagari_hir::{
    analysis::AnalysisDatabase, compile_input::native::checked_native_signature,
    resolver::resolved::ResolvedName,
};
use kagari_source::{
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{GenericParam, Ty},
    visibility::Visibility,
};
use std::sync::Arc;

const HOST_MARKER: &str = include_str!("../../../tests/fixtures/admission/host-marker.kgr");

#[test]
fn reserved_native_admission_uses_the_private_abi_not_packaged_source_bytes() {
    let cancel = CancellationToken::default();
    let input = include_foundation(Default::default(), &cancel).unwrap();
    let ops = input.module(&Protocol::Add.module()).unwrap();
    let without_ops = input
        .project_modules(
            |file| (file.id() != ops.id()).then(|| file.module_identity().clone()),
            input.packages().clone(),
            &cancel,
        )
        .unwrap();
    let mut database = AnalysisDatabase::default();
    for (visibility, expected) in [
        ("", None),
        (
            "pub(crate) ",
            Some(AdmissionError::InvalidModule(
                "reserved Native declaration and runtime ABI disagree",
            )),
        ),
    ] {
        assert!(ops.text().contains("native fn range_bound"));
        let edited = ops.text().replace(
            "native fn range_bound",
            &format!("{visibility}native fn range_bound"),
        );
        let replacement = Arc::new(
            SourceFile::new_in_module(
                ops.name(),
                format!("// Independently captured source.\n{edited}"),
                ops.module_identity().clone(),
            )
            .unwrap(),
        );
        let source = without_ops
            .clone()
            .include_files([replacement.clone()], &cancel)
            .unwrap();
        let snapshot = database.snapshot(source, &cancel).unwrap();
        let checked = snapshot.check_program(replacement.id(), &cancel).unwrap();
        assert_eq!(
            CheckedCompilation::from_program(&checked, &cancel).err(),
            expected,
            "reserved Native visibility {visibility:?}"
        );
    }
}

fn host_provider(identity: &ModuleIdentity) -> (ExecutableModule, DefinitionId) {
    let owner = DefinitionId::root(identity.clone()).unwrap();
    let player = owner.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let provider = ExecutableModule {
        identity: identity.clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_paths: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: player.clone(),
            definition: TypeDef {
                name: "Player".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                    path_access: PathAccess::ReadOnly,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
    };
    (provider, player)
}

#[test]
fn source_host_requires_a_schema_from_its_exact_provider_owner() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let owner = ModuleIdentity::root("game");
    let file = document(&mut sources, "marker.kgr", &owner, HOST_MARKER);
    let snapshot = AnalysisDatabase::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let (provider, player) = host_provider(&owner);
    assert_eq!(
        CheckedCompilation::from_program(&checked, &cancel).err(),
        Some(AdmissionError::MissingHostSchema(player.clone())),
    );

    let admitted = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&owner, &provider)],
        &cancel,
    )
    .unwrap();
    let module = admitted.module(admitted.root()).unwrap();
    let [schema] = module.registered_host_schemas() else {
        panic!("exactly one projected Host schema");
    };
    assert_eq!(schema.declaration, player);
    assert_eq!(schema.definition, provider.host_schemas[0].definition);
    assert!(module.registered_host_paths().is_empty());
    let types = &admitted.exports().namespaces()[&owner].types;
    assert_eq!(types.len(), 1);
    assert!(types.contains_key("Player"));

    let outside = owner.child("outside").unwrap();
    for (evidence, reason) in [
        (
            vec![(&outside, &provider)],
            "provider owner outside checked closure",
        ),
        (
            vec![(&owner, &provider), (&owner, &provider)],
            "duplicate provider owner",
        ),
    ] {
        assert_eq!(
            CheckedCompilation::from_program_with_provider_evidence(&checked, &evidence, &cancel)
                .err(),
            Some(AdmissionError::InvalidModule(reason)),
        );
    }
}

#[test]
fn host_evidence_matches_the_checked_schema_and_path_scope() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let owner = ModuleIdentity::root("game");
    let file = document(&mut sources, "marker.kgr", &owner, HOST_MARKER);
    let foreign_owner = ModuleIdentity::root("detached-provider");
    let foreign_file = document(
        &mut sources,
        "detached-provider.kgr",
        &foreign_owner,
        HOST_MARKER,
    );
    let mut database = AnalysisDatabase::default();
    let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let (provider, player) = host_provider(&owner);
    let (wrong_owner, _) = host_provider(&foreign_owner);

    let mut generic = provider.clone();
    generic.host_schemas[0]
        .definition
        .generic_params
        .push(GenericParam {
            owner: (&player).into(),
            position: 0,
        });
    let mut with_field = provider.clone();
    with_field.host_schemas[0].definition.fields.push(FieldDef {
        name: "hp".into(),
        ty: Ty::Builtin(BuiltinType::I32),
        mutable: false,
        visibility: Visibility::Public,
        host_policy: Some(HostFieldPolicy {
            readable: true,
            path_access: PathAccess::ReadOnly,
        }),
    });
    let mut duplicate = provider.clone();
    duplicate
        .host_schemas
        .push(provider.host_schemas[0].clone());
    let mut readable = provider.clone();
    readable.host_paths.push(HostPathDeclaration {
        root: player.clone(),
        segments: vec![HostPathSegmentDeclaration::Index(
            HostIndexSegmentDeclaration {
                slot: 0,
                collection: Ty::Host(player.clone()),
                index: Ty::Builtin(BuiltinType::I32),
                result: Ty::Builtin(BuiltinType::I32),
                access: PathAccess::ReadOnly,
            },
        )],
        access: PathAccess::ReadOnly,
        schema_epoch: 1,
    });
    let admitted = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        &[(&owner, &readable)],
        &cancel,
    )
    .unwrap();
    let module = admitted.module(&owner).unwrap();
    assert_eq!(
        module.registered_host_paths(),
        readable.host_paths.as_slice()
    );
    assert_eq!(
        module.registered_host_paths()[0].root,
        module.registered_host_schemas()[0].declaration
    );

    let mut writable = readable.clone();
    writable.host_paths[0].access = PathAccess::ReadWrite;
    let foreign_analysis = snapshot.file(foreign_file).unwrap().result().facts();
    let foreign = foreign_analysis
        .declarations
        .definition(ResolvedName::NativeType(
            foreign_analysis.lowered.module.native_types[0].id,
        ))
        .unwrap();
    assert_eq!(foreign.name(), player.name());
    assert_eq!(foreign.module(), &foreign_owner);
    assert!(checked.dependencies(&foreign_owner).is_none());
    let mut foreign_path = readable;
    let [HostPathSegmentDeclaration::Index(index)] =
        foreign_path.host_paths[0].segments.as_mut_slice()
    else {
        panic!("the provider path has one index step");
    };
    index.result = Ty::Host(foreign.clone());

    for (record, reason) in [
        (wrong_owner, "provider module identity mismatch"),
        (generic, "Host declaration and provider schema disagree"),
        (with_field, "Host declaration and provider schema disagree"),
        (duplicate, "duplicate provider Host schema"),
        (
            writable,
            "provider path disagrees with checked Host schemas or access",
        ),
        (
            foreign_path,
            "definition reference or contract missing from checked scope",
        ),
    ] {
        assert_eq!(
            CheckedCompilation::from_program_with_provider_evidence(
                &checked,
                &[(&owner, &record)],
                &cancel,
            )
            .err(),
            Some(AdmissionError::InvalidModule(reason)),
        );
    }

    for (source, reason) in [
        (
            include_str!("../../../tests/fixtures/admission/host-with-field.kgr"),
            "Host declaration and provider schema disagree",
        ),
        (
            include_str!("../../../tests/fixtures/admission/same-named-struct.kgr"),
            "definition reference or contract missing from checked scope",
        ),
    ] {
        sources
            .set("marker.kgr", source.into(), SourceLayer::Overlay)
            .unwrap();
        let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
        let checked = snapshot.check_program(file, &cancel).unwrap();
        assert_eq!(
            CheckedCompilation::from_program_with_provider_evidence(
                &checked,
                &[(&owner, &provider)],
                &cancel,
            )
            .err(),
            Some(AdmissionError::InvalidModule(reason)),
        );
    }
}

#[test]
fn source_native_requires_the_exact_binding_identity_even_with_matching_types() {
    let cancel = CancellationToken::default();
    let owner = ModuleIdentity::root("provider");
    let mut sources = SourceDatabase::default();
    let file = document(
        &mut sources,
        "bindings.kgr",
        &owner,
        "pub native fn first(x: i32) -> i32; pub native fn other(x: i32) -> i32;",
    );
    let source = sources.snapshot();
    let mut database = AnalysisDatabase::default();
    let signatures = database.signatures(source.clone(), &cancel).unwrap();
    let signatures = signatures.file(file).unwrap();
    let module = DefinitionId::root(owner.clone()).unwrap();
    let native_declarations = ["first", "other"]
        .map(|name| {
            let id = module.child(DefinitionKind::Function, name, 0).unwrap();
            let checked = checked_native_signature(signatures, &id, &cancel).unwrap();
            NativeDeclaration {
                declaration: id.clone(),
                function: FnDecl {
                    signature: checked.signature,
                    implementation: CallableImplementation::Native(id),
                    host_policy: None,
                    method_policy: Default::default(),
                },
                path_operation: None,
                concrete_result: None,
                callable_requirements: vec![],
            }
        })
        .into();
    let mut provider = ExecutableModule {
        identity: owner.clone(),
        native_declarations,
        native_storage: vec![],
        host_paths: vec![],
        host_schemas: vec![],
    };
    let snapshot = database.snapshot(source, &cancel).unwrap();
    let checked = snapshot.check_program(file, &cancel).unwrap();
    let admission_error = |provider: &ExecutableModule| {
        CheckedCompilation::from_program_with_provider_evidence(
            &checked,
            &[(&owner, provider)],
            &cancel,
        )
        .err()
    };
    assert_eq!(admission_error(&provider), None);

    provider.native_declarations[0].function.implementation = provider.native_declarations[1]
        .function
        .implementation
        .clone();
    assert_eq!(
        admission_error(&provider),
        Some(AdmissionError::InvalidModule(
            "Native declaration and provider signature disagree",
        )),
    );
}

#[test]
fn admission_attaches_static_initializer_provenance_without_retaining_other_body_facts() {
    let program = program_ok(include_str!(
        "../../../tests/fixtures/updates/initializer-evidence.kgr"
    ));
    let admitted = compilation(&program);
    let module = admitted.module(admitted.root()).unwrap();
    let [item] = module.headers().statics else {
        panic!("one checked static");
    };
    let span = module.static_initializer_span(item.id).unwrap();
    assert_eq!(
        &module.source().text()[span.start..span.end],
        "((helper() + C))"
    );

    let evidence = module.provenance();
    let [initializer] = evidence.initializers.as_slice() else {
        panic!("one admitted initializer");
    };
    assert_eq!(initializer.declaration.module(), admitted.root());
    assert_eq!(initializer.declaration.name(), Some("N"));
    let body = evidence
        .bodies
        .iter()
        .find(|body| body.declaration == initializer.declaration)
        .unwrap();
    assert_eq!(body.kind, SourceBodyKind::StaticInitializer);
    assert_eq!(body.initializer, Some(TokenRange { start: 0, end: 9 }));
    assert_eq!(
        body.tokens
            .iter()
            .map(|token| token.text.as_str())
            .collect::<Vec<_>>(),
        ["(", "(", "helper", "(", ")", "+", "C", ")", ")"],
    );
    assert!(body.facts.iter().any(|fact| {
        fact.kind == FactKind::Reference
            && fact
                .targets
                .iter()
                .any(|target| target.module() == admitted.root() && target.name() == Some("C"))
    }));
    for (name, kind) in [
        ("C", SourceBodyKind::Constant),
        ("helper", SourceBodyKind::Function),
    ] {
        assert!(
            evidence
                .bodies
                .iter()
                .any(|body| { body.declaration.name() == Some(name) && body.kind == kind })
        );
    }
    assert!(
        evidence
            .bodies
            .iter()
            .filter(|body| body.kind != SourceBodyKind::StaticInitializer)
            .all(|body| {
                body.initializer.is_none() && body.tokens.is_empty() && body.facts.is_empty()
            })
    );

    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        CheckedCompilation::from_program(&program, &cancelled).err(),
        Some(AdmissionError::Cancelled),
    );
}

#[test]
fn standard_source_does_not_supply_authored_native_evidence() {
    let program = program_ok(include_str!(
        "../../../tests/fixtures/admission/standard-math.kgr"
    ));
    let math = ModuleIdentity::new("kagari-std", ["math"]).unwrap();
    assert!(program.dependencies(&math).is_some());
    let providers = standard::evidence()
        .iter()
        .map(|record| (&record.identity, record))
        .filter(|(owner, _)| *owner != &math && program.dependencies(owner).is_some())
        .collect::<Vec<_>>();
    let Err(AdmissionError::MissingNativeEvidence(entry)) =
        CheckedCompilation::from_program_with_provider_evidence(
            &program,
            &providers,
            &CancellationToken::default(),
        )
    else {
        panic!("checked standard source does not supply executable Native evidence");
    };
    assert_eq!(entry.module(), &math);
    let admitted = compilation(&program);
    assert!(
        admitted
            .module(entry.module())
            .unwrap()
            .admitted_native_declaration(&entry)
            .is_some()
    );
}

#[test]
fn imported_native_interface_fields_without_executable_adapters_are_rejected() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let provider = ModuleIdentity::root("counter-api");
    let importer = ModuleIdentity::root("app");
    document(
        &mut sources,
        "api.kgr",
        &provider,
        include_str!("../../../tests/fixtures/admission/native-field-provider.kgr"),
    );
    let root = document(
        &mut sources,
        "app.kgr",
        &importer,
        include_str!("../../../tests/fixtures/admission/native-field-user.kgr"),
    );
    let source = with_dependency(sources.snapshot(), &importer, "api", &provider);
    let snapshot = AnalysisDatabase::default()
        .snapshot(source, &cancel)
        .unwrap();
    let checked = snapshot.check_program(root, &cancel).unwrap();
    assert!(checked.dependencies(&importer).unwrap().contains(&provider));
    assert_eq!(
        CheckedCompilation::from_program(&checked, &cancel).err(),
        Some(AdmissionError::InvalidModule(
            "Native interface fields have no executable adapters",
        )),
    );
}
