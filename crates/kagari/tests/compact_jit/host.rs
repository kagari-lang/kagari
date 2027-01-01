//! Host retention and storage checks across native and mixed calls.
use super::{
    DATA, MICRO_N, compile, counted_entries, function_ref, instructions, opcode_pc,
    release_lowering, source_expression,
};
use kagari::{
    JitMode,
    engine::{
        source::{SourceSession, prepare},
        with_jit,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    native::jit,
    word::{Opcode, Operands},
};
use kagari_exec::{
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    ids::FunctionRef,
    jit::{ConstructorKind, JitInstruction},
};
use kagari_runtime::{
    compact::{
        CompactProviders, Declared, HostDeclaration, HostFieldBinding, HostPackage, HostRoot,
        HostSchema, Program, RuntimeLimits, StringRoot,
    },
    error::RuntimeErrorKind,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::{slice, sync::Arc};

const HOST_PROVIDER: &str = include_str!("../fixtures/embedding/jit/reference-host-provider.kgr");
const HOST_CLIENT: &str = include_str!("../fixtures/embedding/jit/reference-host-client.kgr");

struct Player;

impl HostDeclaration for Player {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::root("host_probe"))
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap()
    }
}

fn check_capture_materialization(
    program: &Program,
    schema: &Arc<HostSchema>,
    pure_pc: usize,
    array_pc: usize,
    host_array_pc: usize,
    cell_pc: usize,
    cancel: &CancellationToken,
) {
    let pure = program.bind::<(StringRoot,), i32>("pure_capture").unwrap();
    let cell = program.bind::<(i32,), i32>("cell_capture").unwrap();
    let array = program.bind::<(i32,), i32>("array_capture").unwrap();
    let host_array = program.bind::<(), i32>("host_array_capture").unwrap();
    // Only the string, array or cell fits, never its closure too.
    let tiny = || {
        program.runtime(RuntimeLimits {
            max_heap_bytes: 16,
            ..Default::default()
        })
    };
    let mut actor = tiny();
    let host = actor.register_host_as::<Player, _>(schema, 17_i32).unwrap();
    let text = actor.root_string_with_cancel("abc", cancel).unwrap();
    actor.set_public_jit_entries(true);
    let error = actor.call(pure, (&text,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.location().unwrap().word_pc(), pure_pc);
    actor.set_public_jit_entries(false);
    let before = actor.jit_entries();
    assert_eq!(actor.call(pure, (&text,)).unwrap(), 3);
    assert_eq!(actor.jit_entries() - before, 1);
    actor.remove_host(&host).unwrap();

    let mut actor = tiny();
    let host = actor.register_host_as::<Player, _>(schema, 17_i32).unwrap();
    actor.set_public_jit_entries(true);
    let error = actor.call(array, (42,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.location().unwrap().word_pc(), array_pc);
    actor.set_public_jit_entries(false);
    let before = actor.jit_entries();
    assert_eq!(actor.call(array, (42,)).unwrap(), 42);
    assert_eq!(actor.jit_entries() - before, 1);
    actor.remove_host(&host).unwrap();

    // An empty [Player] has no current edges, but its type cannot discharge retention.
    let mut actor = tiny();
    assert_eq!(actor.call(host_array, ()).unwrap(), 0);
    let host = actor.register_host_as::<Player, _>(schema, 17_i32).unwrap();
    let before = actor.jit_entries();
    let error = actor.call(host_array, ()).unwrap_err();
    assert_eq!(actor.jit_entries() - before, 1);
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.location().unwrap().word_pc(), host_array_pc);
    actor.remove_host(&host).unwrap();

    // Identical empty traversal, but issuance must force the residual
    // constructor when the capture is a cell, even one containing an i32.
    let mut actor = tiny();
    assert_eq!(actor.call(cell, (23,)).unwrap(), 23);
    let host = actor.register_host_as::<Player, _>(schema, 17_i32).unwrap();
    let before = actor.jit_entries();
    let error = actor.call(cell, (23,)).unwrap_err();
    assert_eq!(actor.jit_entries() - before, 1);
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.location().unwrap().word_pc(), cell_pc);
    actor.remove_host(&host).unwrap();
}

#[test]
fn scoped_host_reference_returns_internally_but_cannot_escape_to_rust() {
    let cancel = CancellationToken::default();
    let declaration = Player::declaration();
    let owner = declaration.module().clone();
    let client = ModuleIdentity::root("reference-host-client");
    let packages = PackageEnvironment::new(
        [
            (owner.package().clone(), PackageScope::default()),
            (
                client.package().clone(),
                PackageScope {
                    dependency_aliases: [("host_probe".into(), owner.package().clone())].into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let field =
        HostFieldRef::new(declaration.child(DefinitionKind::Field, "hp", 0).unwrap()).unwrap();
    let contract = ExecutableModule {
        identity: owner.clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: declaration.clone(),
            definition: TypeDef {
                name: "Player".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![FieldDef {
                    name: "hp".into(),
                    ty: Ty::builtin(BuiltinType::I32),
                    visibility: Visibility::Public,
                    mutable: false,
                    host_policy: Some(HostFieldPolicy { readable: true }),
                }],
                variants: vec![],
            },
        }],
        host_fields: vec![field.clone()],
    };
    let provider = SourceFile::new_in_module(
        "memory:///reference-host-provider.kgr",
        HOST_PROVIDER,
        owner,
    )
    .unwrap();
    let session = SourceSession::core(None, &cancel)
        .unwrap()
        .with_providers(
            SourceSnapshot::single_file(Arc::new(provider)).with_packages(packages.clone()),
            vec![contract.clone()],
            &cancel,
        )
        .unwrap();
    let client =
        SourceFile::new_in_module("memory:///reference-host-client.kgr", HOST_CLIENT, client)
            .unwrap();
    let entry = client.id();
    let checked = session
        .compile_snapshot(
            SourceSnapshot::single_file(Arc::new(client)).with_packages(packages),
            entry,
            &cancel,
        )
        .unwrap();
    let product = prepare(&checked, &release_lowering(&cancel)).unwrap();
    opcode_pc(&product, "middle", Opcode::FormatBuiltin);
    opcode_pc(&product, "observe", Opcode::HostGetFieldScalar);
    let capture_site = |name, named, needs_check| {
        let (pc, target) = instructions(&product, name)
            .iter()
            .find_map(|op| match op.operands {
                Operands::MakeClosure { target, .. } => Some((op.start_pc, target)),
                _ => None,
            })
            .unwrap();
        let body = jit::project(&product, function_ref(&product, name), &cancel).unwrap();
        let site = body
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .find_map(|op| match op {
                JitInstruction::Construct(site) if site.pc as usize == pc => Some(site),
                _ => None,
            })
            .unwrap();
        let expected = if named {
            ConstructorKind::Named
        } else {
            assert_eq!(site.args.roots, 1, "{name}");
            ConstructorKind::Closure(FunctionRef::new(target as usize))
        };
        assert_eq!(site.kind, expected, "{name}");
        assert_eq!(site.requires_host_check, needs_check, "{name}");
        pc
    };
    let capture_pc = capture_site("rejected_capture", false, true);
    let pure_pc = capture_site("pure_capture", false, false);
    let array_pc = capture_site("array_capture", false, false);
    let host_array_pc = capture_site("host_array_capture", false, true);
    opcode_pc(&product, "cell_capture", Opcode::MakeCellScalar);
    let cell_pc = capture_site("cell_capture", false, true);
    capture_site("named_reader", true, true);
    let repeat_site = |name, needs_check| {
        let pc = opcode_pc(&product, name, Opcode::ArrayRepeatRef);
        let body = jit::project(&product, function_ref(&product, name), &cancel).unwrap();
        let check = body
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .find_map(|op| match op {
                JitInstruction::ArrayRepeat {
                    pc: at,
                    requires_host_check,
                    ..
                } if *at == pc => Some(*requires_host_check),
                _ => None,
            });
        assert_eq!(check, Some(needs_check), "{name}");
        pc
    };
    let repeat_pc = repeat_site("repeat_safe", false);
    let stores = [
        ("store_array", "singleton", Opcode::MakeArrayRef, "[player]"),
        (
            "repeat_host",
            "repeat_value",
            Opcode::ArrayRepeatRef,
            "[value; 2]",
        ),
        (
            "repeat_host_pair",
            "repeat_pair",
            Opcode::ArrayRepeatRef,
            "[(value, 0); 2]",
        ),
        (
            "store_struct",
            "store_struct",
            Opcode::MakeStruct,
            "Holder { value: player }",
        ),
    ]
    .map(|(name, body, opcode, expression)| {
        let pc = if opcode == Opcode::ArrayRepeatRef {
            repeat_site(body, true)
        } else {
            opcode_pc(&product, body, opcode)
        };
        (name, body, pc, expression)
    });
    let (engine, schema) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&contract),
        &cancel,
        |package| {
            let schema = package.bind_type::<i32>(&declaration)?;
            package.bind_field(&field, HostFieldBinding::new(|hp: &i32| Ok(*hp)))?;
            Ok(schema)
        },
    )
    .unwrap();
    let engine = super::mixed_engine(engine, &product, "middle");
    let program = engine.link(product, &cancel).unwrap();
    check_capture_materialization(
        &program,
        &schema,
        pure_pc,
        array_pc,
        host_array_pc,
        cell_pc,
        &cancel,
    );
    let scoped = program
        .bind_scoped::<i32, (), i32>("scoped", &schema)
        .unwrap();
    let escape = program
        .bind_scoped::<i32, (), HostRoot<Player, Declared>>("escape", &schema)
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());

    // Both calls to interpreted middle return into native code; only escape
    // actually returns the scoped capability to the host boundary.
    let mut hp = 17;
    assert_eq!(
        actor
            .scope_host_with_cancel(&scoped, &mut hp, (), &cancel)
            .unwrap(),
        17
    );
    assert_eq!(
        actor.jit_entries(),
        counted_entries(2, 3),
        "scoped and leaf enter through Runtime; observe is private"
    );
    let before = actor.jit_entries();
    let Err(error) = actor.scope_host_with_cancel(&escape, &mut hp, (), &cancel) else {
        panic!("a scoped Host loan escaped through a native result");
    };
    assert_eq!(
        actor.jit_entries() - before,
        2,
        "only escape and leaf enter JIT"
    );
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert_eq!(
        error.to_string(),
        "scoped Host capability cannot be retained"
    );

    let mut next = 53;
    let before = actor.jit_entries();
    assert_eq!(
        actor
            .scope_host_with_cancel(&scoped, &mut next, (), &cancel)
            .unwrap(),
        53
    );
    assert_eq!(actor.jit_entries() - before, counted_entries(2, 3));

    // Preserve the actual Host read, then allow a pure scalar call in its
    // scope. The one-element array also warms the small-object page before
    // the reference constructor probes below.
    let computed = program
        .bind_scoped::<i32, (), i32>("computed", &schema)
        .unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor
            .scope_host_with_cancel(&computed, &mut hp, (), &cancel)
            .unwrap(),
        18
    );
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted, counts.aot), (2, 0, 0));
    let before = actor.jit_entries();
    assert_eq!(
        actor
            .scope_host_with_cancel(&computed, &mut next, (), &cancel)
            .unwrap(),
        54
    );
    assert_eq!(actor.jit_entries() - before, 1);

    // Even a statically empty traversal cannot skip retaining a scoped
    // capture. The check belongs to construction, before the callee poll.
    let rejected = program
        .bind_scoped::<i32, (), i32>("rejected_capture", &schema)
        .unwrap();
    let before = actor.jit_entries();
    let error = actor
        .scope_host_with_cancel(&rejected, &mut next, (), &cancel)
        .unwrap_err();
    assert_eq!(actor.jit_entries() - before, 1);
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert_eq!(
        error.to_string(),
        "scoped Host capability cannot be retained"
    );
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("rejected_capture"));
    assert_eq!(at.word_pc(), capture_pc);

    // Warm the repeat class, then observe the same inner array through both
    // copies while the scoped Host loan is live. Oversize still faults here.
    let repeat = program
        .bind_scoped::<i32, (u64,), i32>("repeat_safe", &schema)
        .unwrap();
    for value in [&mut hp, &mut next] {
        let expected = *value + 1;
        let before = actor.jit_entries();
        assert_eq!(
            actor
                .scope_host_with_cancel(&repeat, value, (2,), &cancel)
                .unwrap(),
            expected
        );
        assert_eq!(actor.jit_entries() - before, 1);
    }
    let error = actor
        .scope_host_with_cancel(&repeat, &mut hp, (u64::MAX,), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.location().unwrap().word_pc(), repeat_pc);

    // Each probe would return a scalar if the allocation succeeded: rejecting
    // a scoped result at the Rust boundary cannot mask a missed storage check.
    for (name, body, pc, expression) in stores {
        let store = program.bind_scoped::<i32, (), i32>(name, &schema).unwrap();
        let before = actor.jit_entries();
        let error = actor
            .scope_host_with_cancel(&store, &mut hp, (), &cancel)
            .unwrap_err();
        // The generic array helpers use a private entry from the scoped caller.
        let entries = if body == name {
            1
        } else {
            counted_entries(1, 2)
        };
        assert_eq!(actor.jit_entries() - before, entries, "{name}");
        assert_eq!(error.kind(), RuntimeErrorKind::EngineFault);
        assert_eq!(
            error.to_string(),
            "direct Host capabilities cannot enter ordinary script storage"
        );
        let location = error.location().unwrap();
        assert_eq!(location.function().declaration.name(), Some(body));
        assert_eq!(location.word_pc(), pc);
        assert_eq!(
            source_expression(
                location.source().unwrap(),
                "memory:///reference-host-client.kgr",
                HOST_CLIENT,
            ),
            expression
        );
    }

    // array_ref_rw_host is the unchanged managed-reference workload with an
    // installed Host registry, not a workload that stores Host handles.
    let product = compile(
        "memory:///jit-ref-data.kgr",
        &DATA.replace("__N__", &MICRO_N.to_string()),
        &cancel,
    );
    opcode_pc(&product, "array_ref_rw", Opcode::ArraySetRef);
    let program = with_jit(engine, JitMode::Eager)
        .unwrap()
        .link(product, &cancel)
        .unwrap();
    let array_ref_rw = program.bind::<(), i32>("array_ref_rw").unwrap();
    let mut actor = program.runtime(Default::default());
    actor.register_host_as::<Player, _>(&schema, 0_i32).unwrap();
    assert_eq!(
        actor.call_with_cancel(array_ref_rw, (), &cancel).unwrap(),
        8
    );
    assert_eq!(actor.jit_entries(), 1, "array_ref_rw_host");
}
