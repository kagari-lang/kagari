use crate::{
    BytecodeArtifact,
    context::ExecutionContext,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source::{ArtifactOptions, CheckedModule, NativeInputExport},
        source_bindings::{BindingError, NativeBindings, NativeCallableContract, NativeTarget},
    },
    error::EmbeddingError,
    program::Program,
    runtime::Runtime,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, PackageId, map::DefinitionContext,
        metadata::DefinitionMetadata, scoped::DefinitionReferences, table::DefinitionTable,
    },
};
use kagari_package::{
    filesystem::FilesystemSources,
    host::HostPackage,
    identity::PackageFamily,
    modules::VirtualSources,
    project::{ProjectInputs, ProjectOptions},
    snapshot::ProgramInputs,
};
use kagari_runtime::{
    error::RuntimeErrorKind,
    host::{HostError, HostObjectId, HostPathAdapter, HostSchemaEpoch},
    module::entry::ProgramEntry,
    native::{
        assembly::authoring::PendingBinding,
        binding::{NativeBinding, NativeResult},
        context::NativeCall,
        declarations::SelectedCall,
        host,
        installation::source::HostRegistrations,
        typed::NativeContext,
        views::ValueHandle,
    },
    value::view::ValueView,
};
use kagari_source::{
    declaration_tree,
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_types::{
    declaration::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        host::{
            HostCallPolicy, HostFieldPolicy, HostFunctionEffects, HostPassingStyle,
            HostReflectionPolicy, HostTypeOwnership, HostTypePolicy, PathAccess,
        },
        path::{
            HostIndexSegmentDeclaration, HostPathDeclaration, HostPathSegmentDeclaration,
            HostVirtualSegmentDeclaration, NativePathOperation, NativePathOperationKind,
        },
        requirement::NativeCallableRequirement,
    },
    scalar::BuiltinType,
    ty::Ty,
    visibility::Visibility,
};
use std::{
    cell::Cell,
    path::Path,
    rc::Rc,
    slice,
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
    },
};

const NUMBER: &str = include_str!("../../../tests/fixtures/authored_providers/number.kgr");
const NUMBER_CALLER: &str =
    include_str!("../../../tests/fixtures/authored_providers/number_caller.kgr");
const METHODS: &str = include_str!("../../../tests/fixtures/authored_providers/methods.kgr");
const DEFAULT_CALLER: &str =
    include_str!("../../../tests/fixtures/authored_providers/default_caller.kgr");
const OVERRIDE_CALLER: &str =
    include_str!("../../../tests/fixtures/authored_providers/override_caller.kgr");
const NUMBER_TARGET: NativeTarget<'_> = NativeTarget::Function { name: "number" };
const ADVANCED: &str = include_str!("../../../tests/fixtures/authored_providers/advanced.kgr");
const ADVANCED_CALLER: &str =
    include_str!("../../../tests/fixtures/authored_providers/advanced_caller.kgr");
const PLAYER: HostObjectId = HostObjectId(7);
const PLAYER_SCHEMA_EPOCH: u16 = 27;

fn root(package: PackageId) -> ModuleIdentity {
    ModuleIdentity {
        package,
        path: vec![],
    }
}

fn install_source(
    bindings: NativeBindings<'_>,
    host: HostRegistrations,
    cancel: &CancellationToken,
) -> KagariEngine {
    let declaration = bindings.declaration();
    let packages = PackageEnvironment::new(
        [(
            declaration.identity().package.clone(),
            PackageScope::default(),
        )]
        .into(),
    )
    .unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_source_providers(
            slice::from_ref(declaration),
            packages,
            vec![bindings],
            host,
            cancel,
        )
        .expect("seal the authored source provider");
    builder.build().unwrap()
}

fn compile_caller(
    engine: &KagariEngine,
    provider: &ModuleDecl,
    name: &str,
    text: &str,
    cancel: &CancellationToken,
) -> CheckedModule {
    let caller = PackageId(name.into());
    let provider = provider.identity().package.clone();
    let packages = PackageEnvironment::new(
        [
            (provider.clone(), PackageScope::default()),
            (
                caller.clone(),
                PackageScope {
                    dependency_aliases: [("provider".into(), provider)].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let source = SourceDatabase::default()
        .replace_captured(
            vec![CapturedSource {
                key: format!("memory://{name}.kgr"),
                display_name: format!("{name}.kgr"),
                module: root(caller.clone()),
                text: text.into(),
            }],
            packages,
            cancel,
        )
        .unwrap();
    let file = source.module(&root(caller)).unwrap().id();
    engine
        .compile_snapshot(source, file, cancel)
        .unwrap_or_else(|error| panic!("check caller {name}: {error:?}"))
}

fn source_free_program(
    engine: &KagariEngine,
    checked: &CheckedModule,
    cancel: &CancellationToken,
) -> Program {
    let artifact = engine
        .emit_artifact(
            checked,
            ArtifactOptions {
                native_input: NativeInputExport::BytecodeOnly,
                ..Default::default()
            },
        )
        .expect("emit authored Native imports");
    let bytes = artifact.records().to_bytes(artifact.definitions()).unwrap();
    let program = Program::from_artifact(
        BytecodeArtifact::from_bytes(&bytes).unwrap(),
        &Default::default(),
        cancel,
    )
    .expect("decode and verify the bytecode without providers");
    assert!(program.bytecode().source_package().is_none());
    program
}

fn execute(runtime: &mut Runtime, program: &Program) -> i32 {
    let loaded = runtime
        .load_program(program, Default::default())
        .expect("link against the runtime's installed providers");
    runtime
        .execute(
            &loaded,
            ProgramEntry::Main,
            &[],
            &ExecutionContext::default(),
        )
        .unwrap()
        .return_value
        .as_i32()
        .unwrap()
}

fn number_binding(declaration: &ModuleDecl) -> NativeBindings<'_> {
    let mut bindings = NativeBindings::new(declaration);
    bindings
        .bind(
            NUMBER_TARGET,
            |_: &mut NativeContext<'_>, (value,): (i32,)| Ok(value + 1),
        )
        .unwrap();
    bindings
}

#[test]
fn attributed_native_function_links_only_against_the_matching_installation() {
    let cancel = CancellationToken::default();
    let owner = root(PackageId("sdk-number".into()));
    let declaration = ModuleDecl::from_source(owner.clone(), NUMBER).unwrap();
    let engine = install_source(number_binding(&declaration), Default::default(), &cancel);
    let unbound = engine.compile_source(SourceFile::new("memory://unbound.kgr", NUMBER_CALLER));
    assert!(
        matches!(unbound, Err(EmbeddingError::Diagnostics { diagnostics })
        if diagnostics.iter().any(|diagnostic| diagnostic.message.contains("provider")))
    );
    let checked = compile_caller(
        &engine,
        &declaration,
        "number-caller",
        NUMBER_CALLER,
        &cancel,
    );
    let program = source_free_program(&engine, &checked, &cancel);
    let installation = engine.native_installation().clone();
    drop(checked);
    drop(engine);

    let changed = ModuleDecl::from_source(owner, NUMBER.replace("-> i32", "-> i64")).unwrap();
    let mut bindings = NativeBindings::new(&changed);
    bindings
        .bind(
            NUMBER_TARGET,
            |_: &mut NativeContext<'_>, (value,): (i32,)| Ok(i64::from(value) + 1),
        )
        .unwrap();
    let wrong = install_source(bindings, Default::default(), &cancel);
    for (mut runtime, reason) in [
        (Runtime::default(), "native binding is not installed"),
        (
            wrong.native_installation().runtime(Default::default()),
            "native binding differs from its registered contract",
        ),
    ] {
        let error = runtime
            .load_program(&program, Default::default())
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
        assert!(
            error.to_string().contains(reason),
            "expected {reason}: {error}"
        );
    }
    assert_eq!(
        execute(&mut installation.runtime(Default::default()), &program),
        42
    );
}

#[test]
fn sessions_share_native_preparation_but_select_default_override_and_inherent_bodies() {
    let cancel = CancellationToken::default();
    let declaration =
        ModuleDecl::from_source(root(PackageId("sdk-methods".into())), METHODS).unwrap();
    let mut bindings = NativeBindings::new(&declaration);
    let preparations = Rc::new(Cell::new(0));
    let prepared = preparations.clone();
    bindings
        .bind_contract(
            NativeTarget::TraitDefault {
                trait_name: "Read",
                method: "read",
            },
            |signature, _| {
                Ok(DefinitionMetadata::checked(
                    signature.definitions().clone(),
                    Default::default(),
                    &CancellationToken::default(),
                )
                .unwrap())
            },
            PendingBinding::implementation_with(move |_| {
                prepared.set(prepared.get() + 1);
                Ok(|_: &mut NativeCall<'_>, _: ValueHandle<'_>| -> NativeResult<i32> { Ok(1) })
            }),
        )
        .unwrap();
    for (header, method, result) in [
        ("impl Read for Explicit", "read", 2),
        ("impl Explicit", "raw", 3),
    ] {
        bindings
            .bind(
                NativeTarget::ImplMethod { header, method },
                move |_: &mut NativeCall<'_>, _: ValueHandle<'_>| -> NativeResult<i32> {
                    Ok(result)
                },
            )
            .unwrap();
    }
    assert_eq!(preparations.get(), 0);
    let engine = install_source(bindings, Default::default(), &cancel);
    assert_eq!(preparations.get(), 1);
    for (name, text, expected) in [
        ("default-caller", DEFAULT_CALLER, 1),
        ("override-caller", OVERRIDE_CALLER, 23),
    ] {
        let session = engine.new_session(Default::default());
        let checked = compile_caller(&session, &declaration, name, text, &cancel);
        let program = source_free_program(&session, &checked, &cancel);
        assert_eq!(
            execute(
                &mut session.native_installation().runtime(Default::default()),
                &program
            ),
            expected,
            "{name}"
        );
        assert_eq!(preparations.get(), 1);
    }
}

fn scoped<T: DefinitionReferences>(
    definitions: DefinitionTable,
    value: T,
) -> DefinitionMetadata<T> {
    DefinitionMetadata::checked(definitions, value, &CancellationToken::default()).unwrap()
}

fn player_registrations(
    context: &DefinitionContext,
    owner: &ModuleIdentity,
    hp: Arc<AtomicI32>,
) -> HostRegistrations {
    // Rust declares storage policy in its own scope, before the SDK checks the provider source.
    let root = context.intern_root(owner).unwrap();
    let schema = |name: &str, field: &str, ownership, path_access| {
        let declaration = context
            .intern_child(root, DefinitionKind::HostType, name, 0)
            .unwrap();
        let field_id = context
            .intern_child(declaration, DefinitionKind::Field, field, 0)
            .unwrap();
        let schema = scoped(
            context.snapshot(),
            TypeDeclaration {
                declaration,
                definition: TypeDef {
                    name: name.into(),
                    kind: TypeDefKind::Host(HostTypePolicy {
                        ownership,
                        reflection: HostReflectionPolicy::Hidden,
                        path_access,
                    }),
                    generic_params: vec![],
                    bounds: vec![],
                    fields: vec![FieldDef {
                        name: field.into(),
                        ty: Ty::Builtin(BuiltinType::I32),
                        visibility: Visibility::Public,
                        mutable: false,
                        host_policy: Some(HostFieldPolicy {
                            readable: true,
                            path_access: PathAccess::ReadOnly,
                        }),
                    }],
                    variants: vec![],
                },
            },
        );
        (schema, field_id)
    };
    let (player, field) = schema(
        "Player",
        "hp",
        HostTypeOwnership::HostRoot,
        PathAccess::ReadOnly,
    );
    let (child, score) = schema(
        "Child",
        "score",
        HostTypeOwnership::Opaque,
        PathAccess::None,
    );
    let path = |segments| {
        scoped(
            context.snapshot(),
            HostPathDeclaration {
                root: player.records().declaration,
                segments,
                access: PathAccess::ReadOnly,
                schema_epoch: u64::from(PLAYER_SCHEMA_EPOCH),
            },
        )
    };
    let field_path = path(vec![HostPathSegmentDeclaration::Field(field)]);
    let child_type = Ty::Host(child.records().declaration);
    let index = |slot, collection| {
        HostPathSegmentDeclaration::Index(HostIndexSegmentDeclaration {
            slot,
            collection,
            index: Ty::Builtin(BuiltinType::I32),
            result: child_type.clone(),
            access: PathAccess::ReadOnly,
        })
    };
    let nested_path = path(vec![
        index(0, Ty::Host(player.records().declaration)),
        index(1, child_type.clone()),
        HostPathSegmentDeclaration::Virtual(HostVirtualSegmentDeclaration {
            name: "selected".into(),
            result: child_type.clone(),
            access: PathAccess::ReadOnly,
        }),
        HostPathSegmentDeclaration::Field(score),
    ]);
    let field_value = hp.clone();
    let read_field = HostPathAdapter::new().with_read(move |_, invocation| {
        assert_eq!(invocation.root.object_id(), PLAYER);
        assert!(invocation.dynamic_args.as_slice().is_empty());
        Ok(ValueView::from(field_value.load(Ordering::Relaxed)))
    });
    let read_nested = HostPathAdapter::new().with_read(move |_, invocation| {
        assert_eq!(invocation.root.object_id(), PLAYER);
        let [first, second] = invocation.dynamic_args.as_slice() else {
            return Err(HostError::new("expected two path indexes"));
        };
        let first = first.value.as_i32().unwrap();
        let second = second.value.as_i32().unwrap();
        Ok(ValueView::from(hp.load(Ordering::Relaxed) * first + second))
    });
    HostRegistrations {
        types: vec![player, child],
        paths: vec![(field_path, read_field), (nested_path, read_nested)],
    }
}

fn bind_player_operations(
    bindings: &mut NativeBindings<'_>,
    path: DefinitionMetadata<HostPathDeclaration>,
) {
    let policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    let configured = policy.clone();
    bindings
        .bind_contract(
            NativeTarget::Function { name: "player" },
            move |signature, _| {
                Ok(scoped(
                    signature.definitions().clone(),
                    NativeCallableContract {
                        host_policy: Some(configured),
                        ..Default::default()
                    },
                ))
            },
            PendingBinding::implementation(host::callback(policy, |cx, _| {
                let root = cx
                    .runtime()
                    .host()
                    .root(PLAYER)
                    .ok_or_else(|| HostError::new("missing player root"))?;
                let value = cx
                    .runtime_mut()
                    .host_root_value(root)
                    .map_err(|error| HostError::new(error.to_string()))?;
                cx.import(&value)
                    .map_err(|error| HostError::new(error.to_string()))
            })),
        )
        .unwrap();
    bindings
        .bind_contract(
            NativeTarget::ImplMethod {
                header: "impl Player",
                method: "read_nested_score",
            },
            move |_, _| {
                Ok(scoped(
                    path.definitions().clone(),
                    NativeCallableContract {
                        host_policy: Some(HostCallPolicy {
                            passing: vec![HostPassingStyle::Owned; 3],
                            effects: Default::default(),
                        }),
                        path_operation: Some(NativePathOperation {
                            path: path.into_records(),
                            kind: NativePathOperationKind::Read,
                        }),
                        ..Default::default()
                    },
                ))
            },
            PendingBinding::path_operation(),
        )
        .unwrap();
}

fn bind_produce(bindings: &mut NativeBindings<'_>) {
    bindings
        .bind_contract(
            NativeTarget::Function { name: "produce" },
            |signature, catalog| {
                let signature = signature.records();
                let receiver = signature.generic_params[0].as_type();
                let Ty::Trait(interface) = &signature.return_type else {
                    panic!("produce returns an interface")
                };
                let definitions = catalog.definition_context().snapshot();
                let callable_requirements =
                    ["baseline", "bonus"].map(|name| NativeCallableRequirement {
                        receiver: receiver.clone(),
                        interface: interface.clone(),
                        member: definitions
                            .lookup_child(interface.declaration, DefinitionKind::Method, name, 0)
                            .unwrap(),
                        arguments: vec![],
                    });
                Ok(scoped(
                    definitions,
                    NativeCallableContract {
                        callable_requirements: callable_requirements.into(),
                        concrete_result: Some(receiver),
                        ..Default::default()
                    },
                ))
            },
            PendingBinding::implementation_with(|preparation| {
                let declaration = preparation.declaration();
                let baseline = SelectedCall::at_slot(declaration, 0)?;
                let bonus = SelectedCall::at_slot(declaration, 1)?;
                Ok(NativeBinding::declared(
                    declaration,
                    move |cx: &mut NativeContext<'_>, (value,): (i32,)| {
                        let baseline = cx
                            .selected_method::<(i32,), i32>(&baseline)?
                            .call(cx, (value,))?;
                        let bonus = cx
                            .selected_method::<(i32,), i32>(&bonus)?
                            .call(cx, (value,))?;
                        Ok(baseline * 10 + bonus)
                    },
                ))
            }),
        )
        .unwrap();
}

#[test]
fn host_path_and_generic_callable_contracts_execute_from_source_free_artifact() {
    let cancel = CancellationToken::default();
    let owner = root(PackageId("sdk-advanced".into()));
    let declaration = ModuleDecl::from_source(owner.clone(), ADVANCED).unwrap();
    let hp = Arc::new(AtomicI32::new(17));
    let definitions = DefinitionContext::new().unwrap();
    let host = player_registrations(&definitions, &owner, hp.clone());
    let schemas = host.types.clone();
    let [(field_path, _), (nested_path, _)] = host.paths.as_slice() else {
        panic!("expected a direct field path and a mixed path");
    };
    let (field_path, nested_path) = (field_path.clone(), nested_path.clone());
    let mut bindings = NativeBindings::new(&declaration);
    bind_player_operations(&mut bindings, nested_path.clone());
    bind_produce(&mut bindings);
    let engine = install_source(bindings, host, &cancel);
    let checked = compile_caller(
        &engine,
        &declaration,
        "advanced-caller",
        ADVANCED_CALLER,
        &cancel,
    );
    let program = source_free_program(&engine, &checked, &cancel);
    let installation = engine.native_installation().clone();
    drop(checked);
    drop(engine);

    let bytecode = program.bytecode();
    let caller = &bytecode.modules()[bytecode.root().index()];
    let decoded_paths: Vec<_> = caller
        .path_declarations
        .iter()
        .map(|path| {
            scoped(bytecode.definitions().clone(), path.clone())
                .import_into(&definitions, &cancel)
                .unwrap()
                .into_records()
        })
        .collect();
    assert_eq!(decoded_paths.len(), 2);
    for path in [&field_path, &nested_path] {
        assert!(decoded_paths.contains(path.records()), "missing {path:?}");
    }
    let decoded_schemas: Vec<_> = caller
        .external_types
        .iter()
        .map(|schema| {
            scoped(bytecode.definitions().clone(), schema.clone())
                .import_into(&definitions, &cancel)
                .unwrap()
                .into_records()
        })
        .collect();
    assert_eq!(decoded_schemas.len(), schemas.len());
    for schema in &schemas {
        assert!(
            decoded_schemas.contains(schema.records()),
            "missing {schema:?}"
        );
    }

    let mut runtime = installation.runtime(Default::default());
    let loaded = runtime
        .load_program(&program, Default::default())
        .expect("link the source-free artifact's Host and Native imports");
    let path_id = runtime
        .resolve_host_path(&field_path)
        .expect("installed hp path");
    let player = runtime.host().path_descriptor(path_id).unwrap().root_type;
    runtime
        .register_host_root(
            PLAYER,
            player,
            HostSchemaEpoch::new(usize::from(PLAYER_SCHEMA_EPOCH)),
        )
        .unwrap();
    for (value, expected) in [(17, 231), (8, 114)] {
        hp.store(value, Ordering::Relaxed);
        let result = runtime
            .execute(
                &loaded,
                ProgramEntry::Main,
                &[],
                &ExecutionContext::default(),
            )
            .unwrap();
        assert_eq!(result.return_value.as_i32(), Some(expected));
    }
}

fn package_inputs(
    input: &FilesystemSources,
    family: &PackageFamily,
    revision: &str,
    text: &str,
    cancel: &CancellationToken,
) -> ProgramInputs {
    let host = HostPackage::new(
        family.clone(),
        revision,
        "[package]\nname = 'number'\nversion = '1.0.0'\n",
        VirtualSources::new([("src/lib.kgr".into(), Arc::from(text))], cancel).unwrap(),
        cancel,
    )
    .unwrap();
    let options = ProjectOptions {
        hosts: [("host-number".into(), Arc::new(host))].into(),
        ..Default::default()
    };
    ProjectInputs::load(input, "", &options, cancel)
        .unwrap()
        .programs()[""]
        .clone()
}

fn assert_capture_mismatch(error: EmbeddingError, expected: &ModuleIdentity) {
    assert!(
        matches!(&error, EmbeddingError::ProviderBinding(binding)
            if matches!(binding.as_ref(), BindingError::CaptureMismatch(owner) if owner == expected)),
        "expected exact-byte rejection for {expected}, got {error:?}"
    );
}

#[test]
fn strict_host_package_uses_captured_bytes_and_selection_not_the_export_directory() {
    let cancel = CancellationToken::default();
    let directory =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/authored_providers/strict");
    // The configured export path is a regular file and would fail an editor-style load.
    assert!(declaration_tree::load(&directory.join("src/lib.kgr"), false).is_err());
    let input = FilesystemSources::new(&directory).unwrap();
    let family = PackageFamily::host("tests/sdk/authored-providers/host", "number").unwrap();
    let owner = root(family.package_id());
    let declaration = ModuleDecl::from_source(owner.clone(), NUMBER).unwrap();
    let exact = package_inputs(&input, &family, "rev1", NUMBER, &cancel);
    // A trivia-only edit keeps the signature and selection, but not the exact bytes.
    let edited = package_inputs(&input, &family, "rev1", &format!("{NUMBER}\n"), &cancel);
    let reselected = package_inputs(&input, &family, "rev2", NUMBER, &cancel);

    let mut builder = KagariEngine::builder().unwrap();
    builder.source_root(directory.to_str().unwrap()).unwrap();
    let wrong_capture = builder
        .install_package_providers(
            &edited,
            vec![number_binding(&declaration)],
            Default::default(),
            &cancel,
        )
        .unwrap_err();
    assert_capture_mismatch(wrong_capture, &owner);
    builder
        .install_package_providers(
            &exact,
            vec![number_binding(&declaration)],
            Default::default(),
            &cancel,
        )
        .expect("seal bindings from the captured Host package");
    let engine = builder.build().unwrap();
    let checked = engine
        .compile_package(&exact, &cancel)
        .expect("check strict package inputs");
    assert_eq!(
        checked.package_inputs().unwrap().fingerprint(),
        exact.fingerprint()
    );
    let program = source_free_program(&engine, &checked, &cancel);
    assert_eq!(
        execute(
            &mut engine.native_installation().runtime(Default::default()),
            &program
        ),
        100
    );

    assert_capture_mismatch(
        engine.compile_package(&edited, &cancel).unwrap_err(),
        &owner,
    );

    // The cache key also identifies the sealed declaration environment: with the
    // same requested inputs and Native ABI, a changed provider capture is distinct.
    let edited_declaration = ModuleDecl::from_source(owner.clone(), format!("{NUMBER}\n")).unwrap();
    let mut edited_builder = KagariEngine::builder().unwrap();
    edited_builder
        .install_package_providers(
            &edited,
            vec![number_binding(&edited_declaration)],
            Default::default(),
            &cancel,
        )
        .unwrap();
    assert_ne!(
        engine.package_fingerprint(&exact, &cancel).unwrap(),
        edited_builder
            .build()
            .unwrap()
            .package_fingerprint(&exact, &cancel)
            .unwrap(),
    );
    let error = engine.compile_package(&reselected, &cancel).unwrap_err();
    assert!(
        matches!(&error, EmbeddingError::Source { message }
        if message == &format!("script selects a different provider package scope for {}", owner.package.0)),
        "expected a provider scope mismatch, got {error:?}"
    );

    // Adding the optional library must not augment the raw scope used to match
    // the captured host provider, or apply the client's defaults to that provider.
    let raw = exact
        .source_snapshot(&mut SourceDatabase::default(), &cancel)
        .unwrap();
    let mut bundled = KagariEngine::builder().unwrap();
    bundled
        .install_standard_and_providers(
            None,
            slice::from_ref(&declaration),
            raw.packages().clone(),
            vec![number_binding(&declaration)],
            Default::default(),
            &cancel,
        )
        .unwrap();
    let bundled = bundled.build().unwrap();
    let checked = bundled.compile_package(&exact, &cancel).unwrap();
    let scopes = checked.inputs().sources().packages();
    assert!(
        scopes
            .scope(&checked.module_identity().package)
            .unwrap()
            .prelude
            .is_some()
    );
    let provider = scopes.scope(&owner.package).unwrap();
    assert!(provider.prelude.is_none());
    assert!(!provider.dependency_aliases.contains_key("std"));
    assert_eq!(
        provider.selection_fingerprint,
        raw.packages()
            .scope(&owner.package)
            .unwrap()
            .selection_fingerprint
    );
    assert_capture_mismatch(
        bundled.compile_package(&edited, &cancel).unwrap_err(),
        &owner,
    );
    let error = bundled.compile_package(&reselected, &cancel).unwrap_err();
    assert!(
        matches!(&error, EmbeddingError::Source { message }
        if message == &format!("script selects a different provider package scope for {}", owner.package.0)),
        "{error:?}"
    );
}
