//! Managed Host proxies, live access and direct export across native and mixed calls.
use super::{
    DATA, MICRO_N, compile, counted_entries, function_ref, instructions, opcode_pc, patch,
    release_lowering, source_expression, tiered,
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
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    heap::ArrayKind,
    ids::FunctionRef,
    jit::{CallTarget, ConstructorKind, JitInstruction, JitSlot},
};
use kagari_runtime::{
    compact::{
        ArrayRoot, CompactProviders, Declared, ExecutionError, HostDeclaration, HostFieldBinding,
        HostPackage, HostRoot, HostSchema, Program, Runtime, RuntimeLimits, StringRoot,
        gc_stress::Schedule,
    },
    error::RuntimeErrorKind,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::{num::NonZeroU64, slice, sync::Arc};

const HOST_PROVIDER: &str = include_str!("../fixtures/embedding/jit/reference-host-provider.kgr");
const HOST_CLIENT: &str = include_str!("../fixtures/embedding/jit/reference-host-client.kgr");

const CANCEL_HP: i32 = -1;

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
    [pure_pc, array_pc, host_array_pc, cell_pc]: [usize; 4],
    cancel: &CancellationToken,
) {
    let pure = program.bind::<(StringRoot,), i32>("pure_capture").unwrap();
    let cell = program.bind::<(i32,), i32>("cell_capture").unwrap();
    let array = program.bind::<(i32,), i32>("array_capture").unwrap();
    let host_array = program.bind::<(), i32>("host_array_capture").unwrap();
    // Only the string, array or cell fits, never its closure too. Issuing a
    // handle changes neither the public allocation nor the optimized bypass.
    let tiny = || {
        program.runtime(RuntimeLimits {
            max_heap_bytes: 16,
            ..Default::default()
        })
    };
    let check = |mut actor: Runtime,
                 name: &str,
                 pc,
                 expected,
                 call: &dyn Fn(&mut Runtime) -> Result<i32, ExecutionError>| {
        let probe = |actor: &mut Runtime| {
            actor.set_public_jit_entries(true);
            let before = actor.jit_entries();
            let error = call(actor).unwrap_err();
            assert_eq!(actor.jit_entries() - before, 1, "{name}");
            assert_eq!(
                error.kind(),
                RuntimeErrorKind::ResourceLimitExceeded,
                "{name}"
            );
            let at = error.location().unwrap();
            assert_eq!(at.function().declaration.name(), Some(name));
            assert_eq!(at.word_pc(), pc, "{name}");
            actor.set_public_jit_entries(false);
            let before = actor.jit_entries();
            assert_eq!(call(actor).unwrap(), expected, "{name}");
            assert_eq!(actor.jit_entries() - before, 1, "{name}");
        };
        probe(&mut actor);
        let host = actor.register_host_as::<Player, _>(schema, 17_i32).unwrap();
        probe(&mut actor);
        actor.remove_host(&host).unwrap();
    };
    let mut actor = tiny();
    let text = actor.root_string_with_cancel("abc", cancel).unwrap();
    check(actor, "pure_capture", pure_pc, 3, &|actor| {
        actor.call(pure, (&text,))
    });
    check(tiny(), "array_capture", array_pc, 42, &|actor| {
        actor.call(array, (42,))
    });
    check(tiny(), "host_array_capture", host_array_pc, 0, &|actor| {
        actor.call(host_array, ())
    });
    check(tiny(), "cell_capture", cell_pc, 23, &|actor| {
        actor.call(cell, (23,))
    });
}

fn check_stored_export(
    program: &Program,
    schema: &Arc<HostSchema>,
    export_pc: usize,
    read_pc: usize,
    cancel: &CancellationToken,
) {
    type Players = ArrayRoot<HostRoot<Player, Declared>>;
    let scoped = program
        .bind_scoped::<i32, (), Players>("store_array", schema)
        .unwrap();
    let store = program
        .bind::<(HostRoot<Player, Declared>,), Players>("store_array")
        .unwrap();
    let export = program
        .bind::<(Players,), HostRoot<Player, Declared>>("export_item")
        .unwrap();
    let read = program.bind::<(Players,), i32>("read_item").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let mut hp = 17;
    let expired = actor
        .scope_host_with_cancel(&scoped, &mut hp, (), cancel)
        .unwrap();
    assert_eq!(
        actor.jit_entries(),
        counted_entries(1, 2),
        "store_array and singleton"
    );
    actor.collect_idle().unwrap();

    // The array keeps the old proxy alive, not its scope. Reuse the slot and
    // prove that the same instructions can export and read its new occupant.
    let replacement = actor.register_host_as::<Player, _>(schema, 53_i32).unwrap();
    let root = actor.root_host(&replacement).unwrap();
    let live = actor.call(store, (&root,)).unwrap();
    drop(root);
    actor.collect_idle().unwrap();
    let exported = actor.call(export, (&live,)).unwrap();
    let alias = actor.call(store, (&exported,)).unwrap();
    assert_eq!(actor.call(read, (&alias,)).unwrap(), 53);

    let assert_stale = |actor: &mut Runtime, players: &Players| {
        let before = actor.jit_entries();
        let Err(error) = actor.call(export, (players,)) else {
            panic!("an expired array element escaped to Rust");
        };
        assert_eq!(actor.jit_entries() - before, 1);
        assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
        assert_eq!(error.to_string(), "stale Host capability");
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some("export_item"));
        assert_eq!(at.word_pc(), export_pc, "the load itself is not an export");

        let before = actor.jit_entries();
        let error = actor.call(read, (players,)).unwrap_err();
        assert_eq!(actor.jit_entries() - before, 1);
        assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
        assert_eq!(error.to_string(), "stale Host capability");
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some("read_item"));
        assert_eq!(at.word_pc(), read_pc);
        assert_eq!(
            source_expression(
                at.source().unwrap(),
                "memory:///reference-host-client.kgr",
                HOST_CLIENT
            ),
            "players[0].hp"
        );
    };
    assert_stale(&mut actor, &expired);
    assert_eq!(actor.call(read, (&live,)).unwrap(), 53);
    drop((exported, alias));
    actor.remove_host(&replacement).unwrap();
    actor.collect_idle().unwrap();
    assert_stale(&mut actor, &live);
}

fn host_program(source: &str) -> (VerifiedCompactProgram, ExecutableModule) {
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
        SourceFile::new_in_module("memory:///reference-host-client.kgr", source, client).unwrap();
    let entry = client.id();
    let checked = session
        .compile_snapshot(
            SourceSnapshot::single_file(Arc::new(client)).with_packages(packages),
            entry,
            &cancel,
        )
        .unwrap();
    let product = prepare(&checked, &release_lowering(&cancel)).unwrap();
    (product, contract)
}

#[test]
fn host_dispatch_checks_live_receivers_before_entering_script() {
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/host-interface.kgr");
    let cancel = CancellationToken::default();
    let (next, _) = host_program(&SOURCE.replace("19", "37"));
    let method = function_ref(&next, "constant").index();
    for mode in [JitMode::Eager, JitMode::Tiered] {
        let (product, contract) = host_program(SOURCE);
        let cases = ["ancestor", "dynamic", "from_array", "from_cell"]
            .map(|name| (name, opcode_pc(&product, name, Opcode::CallInterface)));
        opcode_pc(&product, "save", Opcode::MakeCellRef);
        for name in ["from_array", "from_cell"] {
            opcode_pc(&product, name, Opcode::MakeInterface);
            let id = function_ref(&product, name);
            assert!(
                product
                    .known_receivers()
                    .iter()
                    .any(|site| site.function == id)
            );
            let body = jit::project(&product, id, &cancel).unwrap();
            assert!(
                body.blocks
                    .iter()
                    .flat_map(|block| &block.instructions)
                    .any(|op| {
                        matches!(op, JitInstruction::Call(site) if matches!(site.target,
                    CallTarget::Interface { implementation: None, .. }))
                    }),
                "{name}"
            );
        }
        let (engine, schema) = HostPackage::install_with_providers(
            CompactProviders::core(&cancel).unwrap(),
            slice::from_ref(&contract),
            &cancel,
            |package| {
                let schema = package.bind_type::<i32>(&Player::declaration())?;
                package.bind_field(
                    &contract.host_fields[0],
                    HostFieldBinding::new(|hp: &i32| Ok(*hp)),
                )?;
                Ok(schema)
            },
        )
        .unwrap();
        let program = with_jit(engine, mode)
            .unwrap()
            .link(product, &cancel)
            .unwrap()
            .into_shared();
        let mut actor = program.runtime(Default::default());
        let save = program
            .bind::<(HostRoot<Player, Declared>,), i32>("save")
            .unwrap();
        let scoped = program
            .bind_scoped::<i32, (), i32>("save", &schema)
            .unwrap();
        let effects = program.bind::<(), i32>("effects").unwrap();
        let calls = cases.map(|(name, pc)| (program.bind::<(), i32>(name).unwrap(), name, pc));
        let warm = |actor: &mut Runtime, constant| {
            for ((call, name, _), expected) in calls.iter().zip([constant, 23, constant, 23]) {
                tiered::until(|| {
                    actor.start_backend_observation();
                    assert_eq!(actor.call(*call, ()).unwrap(), expected, "{name}");
                    let counts = actor.take_backend_observation().unwrap();
                    counts.jit > 0 && counts.interpreted == 0
                });
            }
        };
        let stale = |actor: &mut Runtime| {
            let prior = actor.call(effects, ()).unwrap();
            for &(call, name, pc) in &calls {
                // A freshly captured closure can still be cold after publication.
                tiered::until(|| {
                    actor.start_backend_observation();
                    let error = actor.call(call, ()).unwrap_err();
                    let counts = actor.take_backend_observation().unwrap();
                    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
                    assert_eq!(error.to_string(), "stale Host capability");
                    let at = error.location().unwrap();
                    assert_eq!(at.function().declaration.name(), Some(name));
                    assert_eq!(at.word_pc(), pc, "{name}");
                    assert_eq!(actor.call(effects, ()).unwrap(), prior);
                    counts.jit > 0 && counts.interpreted == 0
                });
            }
        };
        let owner = actor
            .register_host_as::<Player, _>(&schema, 42_i32)
            .unwrap();
        let root = actor.root_host(&owner).unwrap();
        assert_eq!(actor.call(save, (&root,)).unwrap(), 42);
        drop(root);
        actor.collect_idle().unwrap();
        warm(&mut actor, 19);
        let (patch, owners) = patch::replacement(next.program(), method, &cancel);
        let bytes = patch
            .encode(program.patch_predecessor().unwrap(), &cancel)
            .unwrap();
        let update = program
            .patch_base()
            .prepare_bytes(&bytes, &owners, &cancel)
            .unwrap();
        program.publish(update).unwrap();
        warm(&mut actor, 37);
        actor.remove_host(&owner).unwrap();
        let replacement = actor
            .register_host_as::<Player, _>(&schema, 53_i32)
            .unwrap();
        actor.collect_idle().unwrap();
        stale(&mut actor);
        actor.remove_host(&replacement).unwrap();
        tiered::until(|| {
            actor.start_backend_observation();
            assert_eq!(
                actor
                    .scope_host_with_cancel(&scoped, &mut 17_i32, (), &cancel)
                    .unwrap(),
                17
            );
            let counts = actor.take_backend_observation().unwrap();
            counts.jit > 0 && counts.interpreted == 0
        });
        let replacement = actor
            .register_host_as::<Player, _>(&schema, 61_i32)
            .unwrap();
        actor.collect_idle().unwrap();
        stale(&mut actor);
        actor.remove_host(&replacement).unwrap();
    }
}

#[test]
fn scoped_host_reference_returns_internally_but_cannot_escape_to_rust() {
    let cancel = CancellationToken::default();
    let (product, contract) = host_program(HOST_CLIENT);
    let declaration = Player::declaration();
    let field = &contract.host_fields[0];
    opcode_pc(&product, "middle", Opcode::FormatBuiltin);
    opcode_pc(&product, "observe", Opcode::HostGetFieldScalar);
    let capture_site = |name, named| {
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
            ConstructorKind::Closure(FunctionRef::new(target as usize))
        };
        assert_eq!(site.kind, expected, "{name}");
        assert_eq!(site.args.roots, u16::from(!named), "{name}");
        pc
    };
    capture_site("scoped_capture", false);
    capture_site("named_reader", true);
    opcode_pc(&product, "cell_capture", Opcode::MakeCellScalar);
    let captures = [
        "pure_capture",
        "array_capture",
        "host_array_capture",
        "cell_capture",
    ]
    .map(|name| capture_site(name, false));
    let repeat_site = |name| {
        let pc = opcode_pc(&product, name, Opcode::ArrayRepeatRef);
        let body = jit::project(&product, function_ref(&product, name), &cancel).unwrap();
        assert!(body.blocks.iter().flat_map(|block| &block.instructions).any(|op| {
            matches!(op, JitInstruction::ArrayRepeat { pc: at, storage, value: JitSlot::Root(_), .. }
                if *at == pc && storage.physical() == ArrayKind::Ref)
        }), "{name}");
        pc
    };
    let repeat_pc = repeat_site("repeat_safe");
    repeat_site("repeat_value");
    repeat_site("repeat_pair");
    repeat_site("store_struct");
    opcode_pc(&product, "store_struct", Opcode::MakeStruct);
    opcode_pc(&product, "singleton", Opcode::MakeArrayRef);
    let capture_read = opcode_pc(&product, "scoped_capture", Opcode::HostGetFieldScalar);
    let export_pc = opcode_pc(&product, "export_item", Opcode::ReturnRef);
    let read_pc = opcode_pc(&product, "read_item", Opcode::HostGetFieldScalar);
    let interrupt = CancellationToken::default();
    let request = interrupt.clone();
    let (engine, schema) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&contract),
        &cancel,
        |package| {
            let schema = package.bind_type::<i32>(&declaration)?;
            package.bind_field(
                field,
                HostFieldBinding::new(move |hp: &i32| {
                    if *hp == CANCEL_HP {
                        request.cancel();
                    }
                    Ok(*hp)
                }),
            )?;
            Ok(schema)
        },
    )
    .unwrap();
    let engine = super::mixed_engine(engine, &product, "middle");
    let program = engine.link(product, &cancel).unwrap();
    check_capture_materialization(&program, &schema, captures, &cancel);
    check_stored_export(&program, &schema, export_pc, read_pc, &cancel);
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

    // A scoped proxy can be captured and read while its slot is live. Force
    // the public route to materialize and invoke the closure, then exercise
    // the optimized empty traversal on the same actor.
    let capture = program
        .bind_scoped::<i32, (bool,), i32>("scoped_capture", &schema)
        .unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor
            .scope_host_with_cancel(&capture, &mut next, (true,), &cancel)
            .unwrap(),
        106
    );
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted, counts.aot), (3, 0, 0));
    actor.set_public_jit_entries(false);

    // Request cancellation inside the getter, not before JIT admission. The
    // empty arm skips the closure read; the final field access owns the poll.
    let mut marker = CANCEL_HP;
    let before = actor.jit_entries();
    let result = actor.scope_host_with_cancel(&capture, &mut marker, (false,), &interrupt);
    assert!(interrupt.check().is_err());
    assert_eq!(actor.jit_entries() - before, 1);
    if EXECUTION_CANCELLATION {
        let error = result.unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some("scoped_capture"));
        assert_eq!(at.word_pc(), capture_read);
    } else {
        assert_eq!(result.unwrap(), CANCEL_HP);
    }
    let before = actor.jit_entries();
    assert_eq!(
        actor
            .scope_host_with_cancel(&capture, &mut hp, (false,), &cancel)
            .unwrap(),
        17
    );
    assert_eq!(actor.jit_entries() - before, 1);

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

    // Read through the actual stored edges, including a tuple and a struct
    // that must stay rooted across allocation of their enclosing array.
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    for (name, entries) in [
        ("repeat_host", counted_entries(1, 2)),
        ("repeat_host_pair", counted_entries(1, 2)),
        ("store_struct", 1),
    ] {
        let store = program.bind_scoped::<i32, (), i32>(name, &schema).unwrap();
        let before = actor.jit_entries();
        let completed = actor.gc_stress_statistics().unwrap().completed;
        assert_eq!(
            actor
                .scope_host_with_cancel(&store, &mut hp, (), &cancel)
                .unwrap(),
            17,
            "{name}"
        );
        assert_eq!(actor.jit_entries() - before, entries, "{name}");
        assert!(
            actor.gc_stress_statistics().unwrap().completed > completed,
            "{name}"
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
