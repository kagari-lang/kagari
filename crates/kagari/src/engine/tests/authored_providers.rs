use crate::{
    BytecodeArtifact,
    context::ExecutionContext,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source::CheckedModule,
        source_bindings::{BindingError, NativeBindings, NativeCallableContract, NativeTarget},
    },
    error::EmbeddingError,
    program::Program,
    runtime::Runtime,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_exec::declarations::{
    FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
    host::{
        HostCallPolicy, HostFieldPolicy, HostFieldRef, HostFunctionEffects, HostReflectionPolicy,
        HostTypeOwnership, HostTypePolicy,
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
    host::{
        HostError, HostObjectId, HostSchemaEpoch,
        fields::{HostFieldBinding, PreparedHostFieldWrite},
    },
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
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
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

fn install_source(
    bindings: NativeBindings<'_>,
    host: HostRegistrations,
    cancel: &CancellationToken,
) -> KagariEngine {
    let declaration = bindings.declaration();
    let packages = PackageEnvironment::new(
        [(
            declaration.identity().package().clone(),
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
    let caller = PackageId::new(name);
    let provider = provider.identity().package().clone();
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
                module: ModuleIdentity::root(caller.clone()),
                text: text.into(),
            }],
            packages,
            cancel,
        )
        .unwrap();
    let file = source.module(&ModuleIdentity::root(caller)).unwrap().id();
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
        .emit_artifact(checked, Default::default())
        .expect("emit authored Native imports");
    let bytes = artifact.to_bytes().unwrap();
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
    let owner = ModuleIdentity::root("sdk-number");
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
        ModuleDecl::from_source(ModuleIdentity::root("sdk-methods"), METHODS).unwrap();
    let mut bindings = NativeBindings::new(&declaration);
    let preparations = Rc::new(Cell::new(0));
    let prepared = preparations.clone();
    bindings
        .bind_contract(
            NativeTarget::TraitDefault {
                trait_name: "Read",
                method: "read",
            },
            |_, _| Ok(Default::default()),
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

fn player_registrations(owner: &ModuleIdentity, hp: Arc<AtomicI32>) -> HostRegistrations {
    let root = DefinitionId::root(owner.clone()).unwrap();
    let declaration = root.child(DefinitionKind::HostType, "Player", 0).unwrap();
    let field = declaration.child(DefinitionKind::Field, "hp", 0).unwrap();
    let schema = TypeDeclaration {
        declaration,
        definition: TypeDef {
            name: "Player".into(),
            kind: TypeDefKind::Host(HostTypePolicy {
                ownership: HostTypeOwnership::HostRoot,
                reflection: HostReflectionPolicy::Hidden,
            }),
            generic_params: vec![],
            bounds: vec![],
            fields: vec![FieldDef {
                name: "hp".into(),
                ty: Ty::builtin(BuiltinType::I32),
                visibility: Visibility::Public,
                mutable: true,
                host_policy: Some(HostFieldPolicy { readable: true }),
            }],
            variants: vec![],
        },
    };
    let readable = hp.clone();
    let binding = HostFieldBinding::new(move |_, root| {
        assert_eq!(root.object_id(), PLAYER);
        Ok(ValueView::from(readable.load(Ordering::Relaxed)))
    })
    .with_setter(move |_, root, value| {
        assert_eq!(root.object_id(), PLAYER);
        let next = value.as_i32().expect("checked i32");
        let hp = hp.clone();
        Ok(PreparedHostFieldWrite::new(move || {
            hp.store(next, Ordering::Relaxed)
        }))
    });
    HostRegistrations {
        types: vec![schema],
        fields: vec![(HostFieldRef::new(field).unwrap(), binding)],
    }
}

fn bind_player(bindings: &mut NativeBindings<'_>) {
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
            move |_, _| {
                Ok(NativeCallableContract {
                    host_policy: Some(configured),
                    ..Default::default()
                })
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
}

fn bind_produce(bindings: &mut NativeBindings<'_>) {
    bindings
        .bind_contract(
            NativeTarget::Function { name: "produce" },
            |signature, catalog| {
                let receiver = signature.generic_params[0].as_type();
                let TyKind::Trait(interface) = signature.return_type.kind() else {
                    panic!("produce returns an interface")
                };

                let trait_ref = catalog.checked_trait_reference(&interface.declaration)?;
                let callable_requirements =
                    [trait_ref.method("baseline")?, trait_ref.method("bonus")?].map(|member| {
                        NativeCallableRequirement {
                            receiver: receiver.clone(),
                            interface: interface.clone(),
                            member,
                            arguments: vec![],
                        }
                    });
                Ok(NativeCallableContract {
                    callable_requirements: callable_requirements.into(),
                    concrete_result: Some(receiver),
                    ..Default::default()
                })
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
fn host_field_and_generic_callable_contracts_execute_from_source_free_artifact() {
    let cancel = CancellationToken::default();
    let owner = ModuleIdentity::root("sdk-advanced");
    let declaration = ModuleDecl::from_source(owner.clone(), ADVANCED).unwrap();
    let hp = Arc::new(AtomicI32::new(17));
    let host = player_registrations(&owner, hp.clone());
    let schemas = host.types.clone();
    let field = host.fields[0].0.clone();
    let mut bindings = NativeBindings::new(&declaration);
    bind_player(&mut bindings);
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
    assert_eq!(caller.host_fields, vec![field]);
    let decoded_schemas = &caller.external_types;
    assert_eq!(decoded_schemas.len(), schemas.len());
    for schema in &schemas {
        assert!(decoded_schemas.contains(schema), "missing {schema:?}");
    }

    let mut runtime = installation.runtime(Default::default());
    let loaded = runtime
        .load_program(&program, Default::default())
        .expect("link the source-free artifact's Host and Native imports");
    let player = runtime
        .types()
        .get_by_name("sdk-advanced::Player")
        .unwrap()
        .id;
    runtime
        .register_host_root(
            PLAYER,
            player,
            HostSchemaEpoch::new(usize::from(PLAYER_SCHEMA_EPOCH)),
        )
        .unwrap();
    for (value, expected) in [(19, 214), (21, 236)] {
        let result = runtime
            .execute(
                &loaded,
                ProgramEntry::Main,
                &[],
                &ExecutionContext::default(),
            )
            .unwrap();
        assert_eq!(result.return_value.as_i32(), Some(expected));
        assert_eq!(hp.load(Ordering::Relaxed), value);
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
    let owner = ModuleIdentity::root(family.package_id());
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
        if message == &format!("script selects a different provider package scope for {}", owner.package().as_str())),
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
            .scope(checked.module_identity().package())
            .unwrap()
            .prelude
            .is_some()
    );
    let provider = scopes.scope(owner.package()).unwrap();
    assert!(provider.prelude.is_none());
    assert!(!provider.dependency_aliases.contains_key("std"));
    assert_eq!(
        provider.selection_fingerprint,
        raw.packages()
            .scope(owner.package())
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
        if message == &format!("script selects a different provider package scope for {}", owner.package().as_str())),
        "{error:?}"
    );
}
