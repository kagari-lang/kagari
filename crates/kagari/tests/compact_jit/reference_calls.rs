use super::{
    MIXED, MIXED_URI, compile, counted_entries, function_ref, instructions, link_jit, opcode_pc,
    release_lowering, scratch_for, warm_inline_call,
};
use kagari::engine::{
    core_engine,
    source::{SourceSession, prepare},
    with_jit,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{native::jit, word::Opcode};
use kagari_exec::{
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    jit::JitInstruction,
};
use kagari_runtime::{
    compact::{
        ArrayRoot, CompactProviders, ErrorSource, HostDeclaration, HostFieldBinding, HostPackage,
        HostRoot, IndexedRoot, RuntimeLimits,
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
const CONTROL: &str = include_str!("../../../../benchmarks/suites/matched/micro_ops/control.kgr");
const DATA: &str = include_str!("../../../../benchmarks/suites/matched/micro_ops/data.kgr");
const VALUES: &str = include_str!("../../../../benchmarks/suites/matched/micro_ops/values.kgr");
const MICRO_N: u64 = 259; // Wrap the 256-slot array and exercise both propagation branches.

fn mixed_expression(site: &ErrorSource) -> &'static str {
    source_expression(site, MIXED_URI, MIXED)
}

fn source_expression<'a>(site: &ErrorSource, file: &str, text: &'a str) -> &'a str {
    assert_eq!(site.uri(), file);
    let span = site.span();
    &text[span.start as usize..span.end as usize]
}

#[test]
fn reference_calls_preserve_aliases_and_leaf_traps_across_both_routes() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    opcode_pc(&product, "middle", Opcode::FormatBuiltin);
    let divide_pc = opcode_pc(&product, "leaf", Opcode::NumericBinary);
    let limits = scratch_for(&product, &["caller", "middle", "leaf"]);
    let mut returns = instructions(&product, "leaf")
        .iter()
        .filter(|op| op.opcode == Opcode::ReturnRef);
    assert_ne!(
        returns.next().unwrap().operands,
        returns.next().unwrap().operands
    );
    let leaf = product
        .function(function_ref(&product, "leaf"))
        .unwrap()
        .identity
        .clone();
    let program = super::mixed_engine(core_engine(&cancel).unwrap(), &product, "middle")
        .link(product, &cancel)
        .unwrap();
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let caller = program
        .bind::<(ArrayRoot<i32>, ArrayRoot<i32>, i32, bool), ArrayRoot<i32>>("caller")
        .unwrap();
    let mut actor = program.runtime(limits);

    for (mixed, bump, expected, spare_after) in [(false, 7, 52, 45), (true, 3, 51, 48)] {
        let values = actor.call_with_cancel(make, (10,), &cancel).unwrap();
        let spare = actor.call_with_cancel(make, (20,), &cancel).unwrap();
        // A terminal trap takes the same private route as a return.
        // The mixed route still crosses the formatting helper.
        let entries = if mixed { 2 } else { 1 };
        let before = actor.jit_entries();
        let Err(error) = actor.call_with_cancel(caller, (&values, &spare, 0, mixed), &cancel)
        else {
            panic!("expected a leaf division trap (mixed={mixed})");
        };
        assert_eq!(actor.jit_entries() - before, entries, "mixed={mixed}");
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(error.to_string(), "integer division by zero");
        let location = error.location().unwrap();
        assert_eq!(location.function(), &leaf);
        assert_eq!(location.word_pc(), divide_pc);
        assert_eq!(
            mixed_expression(location.source().unwrap()),
            "100 / divisor"
        );
        assert_eq!(
            actor.call_with_cancel(read, (&values,), &cancel).unwrap(),
            bump
        );
        assert_eq!(
            actor.call_with_cancel(read, (&spare,), &cancel).unwrap(),
            20
        );

        if !mixed {
            // Force the same failure through a physical leaf frame.
            actor.set_public_jit_entries(true);
            actor.start_backend_observation();
            let Err(error) = actor.call_with_cancel(caller, (&values, &spare, 0, false), &cancel)
            else {
                panic!("physical leaf should trap");
            };
            actor.set_public_jit_entries(false);
            assert_eq!(actor.take_backend_observation().unwrap().jit, 2);
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
            let at = error.location().unwrap();
            assert_eq!(at.function(), &leaf);
            assert_eq!(at.word_pc(), divide_pc);
            assert_eq!(
                actor.call_with_cancel(read, (&spare,), &cancel).unwrap(),
                20
            );
        }

        // Retry within the mixed route's storage budget. The returned
        // root must alias the original input.
        let before = actor.jit_entries();
        let returned = actor
            .call_with_cancel(caller, (&values, &spare, 4, mixed), &cancel)
            .unwrap();
        assert_eq!(actor.jit_entries() - before, entries, "mixed={mixed}");
        assert_eq!(
            actor.call_with_cancel(read, (&returned,), &cancel).unwrap(),
            expected
        );
        assert_eq!(
            actor.call_with_cancel(read, (&spare,), &cancel).unwrap(),
            spare_after
        );
        let returned = IndexedRoot::from(returned);
        actor
            .reflect_set_index::<i32>(&returned, 0, 91, &cancel)
            .unwrap();
        assert_eq!(
            actor.call_with_cancel(read, (&values,), &cancel).unwrap(),
            91
        );

        if !mixed {
            // Same hot edge, different return slot. The in-place add now
            // doubles spare itself, and the returned root must alias it.
            let before = actor.jit_entries();
            let other = actor
                .call_with_cancel(caller, (&values, &spare, -4, false), &cancel)
                .unwrap();
            assert_eq!(actor.jit_entries() - before, entries);
            assert_eq!(
                actor.call_with_cancel(read, (&other,), &cancel).unwrap(),
                40
            );
            let other = IndexedRoot::from(other);
            actor
                .reflect_set_index::<i32>(&other, 0, 83, &cancel)
                .unwrap();
            assert_eq!(
                actor.call_with_cancel(read, (&spare,), &cancel).unwrap(),
                83
            );
            assert_eq!(
                actor.call_with_cancel(read, (&values,), &cancel).unwrap(),
                7
            );
        }
    }
}

struct Player;

impl HostDeclaration for Player {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::root("host_probe"))
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap()
    }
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
    let capture_pc = opcode_pc(&product, "rejected_capture", Opcode::MakeClosure);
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
    let scoped = program
        .bind_scoped::<i32, (), i32>("scoped", &schema)
        .unwrap();
    let escape = program
        .bind_scoped::<i32, (), HostRoot<Player>>("escape", &schema)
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
    let program = with_jit(engine).unwrap().link(product, &cancel).unwrap();
    let array_ref_rw = program.bind::<(), i32>("array_ref_rw").unwrap();
    let mut actor = program.runtime(Default::default());
    actor.register_host::<Player, _>(&schema, 0_i32).unwrap();
    assert_eq!(
        actor.call_with_cancel(array_ref_rw, (), &cancel).unwrap(),
        8
    );
    assert_eq!(actor.jit_entries(), 1, "array_ref_rw_host");
}

#[test]
fn reference_micro_workloads_and_their_hot_callees_enter_natively() {
    // With public entries each iteration enters step and source on either branch.
    const CHAIN_ENTRIES: u64 = 1 + 2 * MICRO_N;
    type Case = (&'static str, i32, u64);
    let suites: [(&str, &str, &[Case]); 3] = [
        (
            "memory:///jit-ref-data.kgr",
            DATA,
            &[
                ("array_i32_rw", 8, 1),
                ("array_ref_rw", 8, 1),
                ("struct_field_flat_rw", 393, 1),
                ("struct_field_rw", 393, 1),
                ("enum_match", 647, 1 + MICRO_N),
                ("option_chain", 390, CHAIN_ENTRIES),
                ("result_chain", -513, CHAIN_ENTRIES),
            ],
        ),
        (
            "memory:///jit-ref-values.kgr",
            VALUES,
            &[
                ("string_eq_same_ref", 259, counted_entries(1, 2)),
                ("string_eq_different_length", -259, counted_entries(1, 2)),
                ("string_eq_equal_length", -259, counted_entries(1, 2)),
            ],
        ),
        (
            "memory:///jit-ref-control.kgr",
            CONTROL,
            &[("call_multi_arg_ref", 3367, 1 + MICRO_N)],
        ),
    ];
    let cancel = CancellationToken::default();
    let engine = with_jit(core_engine(&cancel).unwrap()).unwrap();
    for (uri, source, cases) in suites {
        let product = compile(uri, &source.replace("__N__", &MICRO_N.to_string()), &cancel);
        let program = engine.link(product, &cancel).unwrap();
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 32 * 1024,
            ..RuntimeLimits::default()
        });
        for &(name, expected, entries) in cases {
            let function = program.bind::<(), i32>(name).unwrap();
            let entries = if matches!(
                name,
                "call_multi_arg_ref" | "enum_match" | "option_chain" | "result_chain"
            ) {
                warm_inline_call(&mut actor, function, &cancel, name, expected, entries);
                1
            } else {
                entries
            };
            let before = actor.jit_entries();
            let result = actor
                .call_with_cancel(function, (), &cancel)
                .unwrap_or_else(|error| panic!("run {name}: {error}"));
            assert_eq!(result, expected, "{name}");
            assert_eq!(actor.jit_entries() - before, entries, "{name}");
        }
    }
}

#[test]
fn packed_access_checks_full_indices_and_recovers_signed_elements() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let write_pc = opcode_pc(&product, "put", Opcode::ArraySetScalar);
    let unit_pc = opcode_pc(&product, "unit_at", Opcode::ArrayGetScalar);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let put = program.bind::<(ArrayRoot<i32>, i64), ()>("put").unwrap();
    let unit = program.bind::<(u64, ()), ()>("unit_at").unwrap();
    let packed = program.bind::<(i8, u16, u64), i64>("packed").unwrap();
    let snapshots = program.bind::<(u64, u64), i32>("snapshots").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 32 * 1024,
        ..RuntimeLimits::default()
    });
    let array = actor.call_with_cancel(make, (7,), &cancel).unwrap();
    for (error, pc) in [
        (
            actor
                .call_with_cancel(put, (&array, 1_i64 << 32), &cancel)
                .unwrap_err(),
            write_pc,
        ),
        (
            actor
                .call_with_cancel(put, (&array, -1), &cancel)
                .unwrap_err(),
            write_pc,
        ),
        (
            actor
                .call_with_cancel(unit, (u64::MAX, ()), &cancel)
                .unwrap_err(),
            unit_pc,
        ),
    ] {
        assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
        assert_eq!(error.location().unwrap().word_pc(), pc);
    }
    assert_eq!(actor.call_with_cancel(read, (&array,), &cancel).unwrap(), 7);
    actor.call_with_cancel(unit, (0, ()), &cancel).unwrap();
    assert_eq!(
        actor
            .call_with_cancel(packed, (i8::MIN, u16::MAX, 0), &cancel)
            .unwrap(),
        65409
    );
    // The count slot has advanced to four. The last array still has three
    // elements. A copy of the preceding array must retain its old identity.
    let error = actor
        .call_with_cancel(snapshots, (3, 3), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    assert_eq!(
        mixed_expression(error.location().unwrap().source().unwrap()),
        "current[index]"
    );
    // The first slot grows by 10 plus each length. Both the last
    // element and len() retain 512 after the count slot advances.
    assert_eq!(
        actor
            .call_with_cancel(snapshots, (512, 511), &cancel)
            .unwrap(),
        512 * 513 / 2 + 10 * 512 + 512 + 512
    );
    assert_eq!(actor.jit_entries(), 9);
}

#[test]
fn repeated_closure_construction_reads_new_captures_and_preserves_dynamic_dispatch() {
    const SOURCE: &str =
        include_str!("../../../kagari-runtime/tests/fixtures/compact-kernel-generic-interface.kgr");
    let cancel = CancellationToken::default();
    let product = compile("memory:///routed.kgr", SOURCE, &cancel);
    let program = link_jit(product, &cancel);
    let routed = program.bind::<(bool,), i32>("routed").unwrap();
    let mut actor = program.runtime(Default::default());
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor.call_with_cancel(routed, (false,), &cancel).unwrap(),
        72
    );
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 7, 0));
    let before = actor.jit_entries();
    assert_eq!(
        actor.call_with_cancel(routed, (true,), &cancel).unwrap(),
        77
    );
    // Bump and the stable view are exact. The loop-carried cursor
    // still makes one dispatch per iteration, including the first.
    let expected = counted_entries(1, 3);
    assert_eq!(actor.jit_entries() - before, expected);
}

#[test]
fn array_fault_preserves_the_prior_write_and_exact_call_across_both_routes() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let pc = opcode_pc(&product, "attempt", Opcode::CallDirect);
    let nested = opcode_pc(&product, "select_wrapper", Opcode::CallDirect);
    let add = opcode_pc(&product, "select_value", Opcode::AddI32);
    let outer = scratch_for(&product, &["attempt"]);
    let wrapper = scratch_for(&product, &["attempt", "select_wrapper"]);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let attempt = program
        .bind::<(ArrayRoot<i32>, u64, i32, bool), i32>("attempt")
        .unwrap();
    // Force physical calls. Each smaller budget stops admission at
    // the exact caller whose child cannot be materialized.
    for (limits, caller, call_pc) in [(outer, "attempt", pc), (wrapper, "select_wrapper", nested)] {
        let mut actor = program.runtime(limits);
        let items = actor.call_with_cancel(make, (9,), &cancel).unwrap();
        assert_eq!(
            actor
                .call_with_cancel(attempt, (&items, 1, 1, false), &cancel)
                .unwrap(),
            10
        );
        actor.set_public_jit_entries(true);
        actor.start_backend_observation();
        let denied = actor
            .call_with_cancel(attempt, (&items, 1, 1, true), &cancel)
            .unwrap_err();
        actor.set_public_jit_entries(false);
        let observed = actor.take_backend_observation().unwrap();
        assert_eq!(observed.jit, if caller == "attempt" { 1 } else { 2 });
        assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
        let at = denied.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some(caller));
        assert_eq!(at.word_pc(), call_pc);
        assert_eq!(
            actor.call_with_cancel(read, (&items,), &cancel).unwrap(),
            11
        );
    }

    let mut actor = program.runtime(RuntimeLimits::default());
    let items = actor.call_with_cancel(make, (1,), &cancel).unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(attempt, (&items, 0, 1, true), &cancel)
            .unwrap(),
        3
    );
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 3);
    let before = actor.jit_entries();
    // Two back edges produce zero. The untaken indexed arm must not
    // inspect MAX. The next invocation reaches it after two iterations.
    assert_eq!(
        actor
            .call_with_cancel(attempt, (&items, u64::MAX, -4, true), &cancel)
            .unwrap(),
        3
    );
    assert_eq!(actor.jit_entries() - before, 1);
    let before = actor.jit_entries();
    let bounds = actor
        .call_with_cancel(attempt, (&items, 1 << 32, -3, true), &cancel)
        .unwrap_err();
    assert_eq!(actor.jit_entries() - before, 1);
    assert_eq!(bounds.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let at = bounds.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("select_value"));
    assert_eq!(mixed_expression(at.source().unwrap()), "items[index]");
    let overflow = actor
        .call_with_cancel(attempt, (&items, 0, i32::MAX, true), &cancel)
        .unwrap_err();
    assert_eq!(overflow.kind(), RuntimeErrorKind::ScriptTrap);
    let at = overflow.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("select_value"));
    assert_eq!(at.word_pc(), add);
    assert_eq!(actor.call_with_cancel(read, (&items,), &cancel).unwrap(), 5);
}

#[test]
fn closure_reads_live_cell_and_array_before_its_terminal_commit() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let accumulate = program
        .bind::<(ArrayRoot<i32>, i32, i32), i32>("accumulate")
        .unwrap();
    let mut actor = program.runtime(Default::default());
    for observed in [true, false] {
        let items = actor.call_with_cancel(make, (2,), &cancel).unwrap();
        if observed {
            actor.set_public_jit_entries(true);
            actor.start_backend_observation();
        }
        let before = actor.jit_entries();
        // First store publishes 16. The second call reads 21 from the
        // captured cell and 16 through the captured array alias.
        assert_eq!(
            actor
                .call_with_cancel(accumulate, (&items, 7, 9), &cancel)
                .unwrap(),
            53
        );
        assert_eq!(actor.jit_entries() - before, if observed { 3 } else { 1 });
        if observed {
            actor.set_public_jit_entries(false);
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!((counts.jit, counts.interpreted), (3, 0));
        }
        assert_eq!(
            actor.call_with_cancel(read, (&items,), &cancel).unwrap(),
            16
        );
    }
    let items = actor.call_with_cancel(make, (2,), &cancel).unwrap();
    let error = actor
        .call_with_cancel(accumulate, (&items, 7, i32::MAX), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(
        mixed_expression(error.location().unwrap().source().unwrap()),
        "total + items[0] + bias + input"
    );
    assert_eq!(
        actor.call_with_cancel(read, (&items,), &cancel).unwrap(),
        16
    );
}

#[test]
fn installed_buffer_preserves_packed_inputs_and_each_native_failure_pc() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let mut calls = instructions(&product, "from_buffer")
        .iter()
        .filter(|op| op.opcode == Opcode::CallNative);
    let new_pc = calls.next().unwrap().start_pc;
    let write_pc = calls.next().unwrap().start_pc;
    let read_pc = calls.next_back().unwrap().start_pc;
    let limits = scratch_for(&product, &["from_buffer"]);
    let program = link_jit(product, &cancel);
    let from_buffer = program.bind::<(u64, u64, i16), i32>("from_buffer").unwrap();
    let mut actor = program.runtime(limits);
    // The installed scalar Buffer adapter needs no child frame.
    // A failed fast bounds check must use the original Native call PC.
    assert_eq!(
        actor
            .call_with_cancel(from_buffer, (2, 1, -128), &cancel)
            .unwrap(),
        -128
    );
    // A populated page must not turn an oversized capacity into a small Buffer.
    let oversized = actor
        .call_with_cancel(from_buffer, ((1u64 << 32) + 2, 1, -128), &cancel)
        .unwrap_err();
    assert_eq!(oversized.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(oversized.location().unwrap().word_pc(), new_pc);
    assert_eq!(
        actor
            .call_with_cancel(from_buffer, (2, 0, -128), &cancel)
            .unwrap(),
        0
    );
    let write = actor
        .call_with_cancel(from_buffer, (1, 0, i16::MIN), &cancel)
        .unwrap_err();
    assert_eq!(write.kind(), RuntimeErrorKind::IndexOutOfBounds);
    assert_eq!(write.location().unwrap().word_pc(), write_pc);
    let bounds = actor
        .call_with_cancel(from_buffer, (2, (1u64 << 32) + 1, -128), &cancel)
        .unwrap_err();
    assert_eq!(bounds.kind(), RuntimeErrorKind::IndexOutOfBounds);
    assert_eq!(bounds.location().unwrap().word_pc(), read_pc);
    assert_eq!(
        mixed_expression(bounds.location().unwrap().source().unwrap()),
        "buffer.read(index)"
    );
    assert_eq!(
        actor
            .call_with_cancel(from_buffer, (2, 1, i16::MIN), &cancel)
            .unwrap(),
        i32::from(i16::MIN)
    );
}

#[test]
fn nested_terminal_buffer_store_cannot_replay_after_a_parent_miss() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let write = opcode_pc(&product, "store_item", Opcode::CallNative);
    let read = opcode_pc(&product, "filled_at", Opcode::CallNative);
    let staged_read = instructions(&product, "staged_slot")
        .iter()
        .rfind(|op| op.opcode == Opcode::CallNative)
        .unwrap()
        .start_pc;
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let peek = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let exchange = program
        .bind::<(ArrayRoot<i32>, u64, u64), i32>("exchange_slot")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let items = actor.call_with_cancel(make, (0,), &cancel).unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(exchange, (&items, 1, 1), &cancel)
            .unwrap(),
        1
    );
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 4);
    let before = actor.jit_entries();
    assert_eq!(
        actor
            .call_with_cancel(exchange, (&items, 1, 1), &cancel)
            .unwrap(),
        2
    );
    // fill may finish with store_item. Its parent still has a fallible read.
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 4));
    for (put, pick, name, pc, saved) in [
        (1, 1u64 << 32, "filled_at", read, 3),
        (1u64 << 32, 1, "store_item", write, 4),
    ] {
        let error = actor
            .call_with_cancel(exchange, (&items, put, pick), &cancel)
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some(name));
        assert_eq!(at.word_pc(), pc);
        assert_eq!(
            actor.call_with_cancel(peek, (&items,), &cancel).unwrap(),
            saved
        );
    }

    // Inside one region a staged edge fills the hole before the vacancy
    // test. Reading the other hole must still replay the increment once.
    let same = program
        .bind::<(ArrayRoot<i32>, u64, u64), i32>("fill_and_read")
        .unwrap();
    let before = actor.jit_entries();
    assert_eq!(actor.call(same, (&items, 1, 1)).unwrap(), 5);
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 2));
    let error = actor.call(same, (&items, 1, 0)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("staged_slot"));
    assert_eq!(at.word_pc(), staged_read);
    assert_eq!(actor.call(peek, (&items,)).unwrap(), 6);
}

#[test]
fn nested_substitutions_share_the_outer_miss_and_preserve_both_commits() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let limit_pc = opcode_pc(&product, "selected", Opcode::CallDirect);
    let add_pc = opcode_pc(&product, "increment", Opcode::AddI32Imm);
    let limits = scratch_for(&product, &["guarded_buffer", "selected"]);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let select = program
        .bind::<(ArrayRoot<i32>, u64), i32>("guarded_buffer")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let items = actor.call_with_cancel(make, (0,), &cancel).unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(select, (&items, 1), &cancel)
            .unwrap(),
        2
    );
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted), (4, 0));
    let before = actor.jit_entries();
    assert_eq!(
        actor
            .call_with_cancel(select, (&items, 1), &cancel)
            .unwrap(),
        3
    );
    assert_eq!(actor.jit_entries() - before, 1);

    // The caller's increment precedes both failures. Only the logical
    // bounds failure also runs the mutation in the terminal block.
    for (index, kind, expression, committed) in [
        (
            0,
            RuntimeErrorKind::ScriptTrap,
            "window.storage.read(index)",
            3,
        ),
        (
            1u64 << 32,
            RuntimeErrorKind::HostCallFailure,
            "alloc::buffer::fail_bounds()",
            14,
        ),
    ] {
        let error = actor
            .call_with_cancel(select, (&items, index), &cancel)
            .unwrap_err();
        assert_eq!(error.kind(), kind);
        if kind == RuntimeErrorKind::HostCallFailure {
            assert_eq!(
                error.to_string(),
                "native call failed: collection index out of bounds"
            );
        }
        assert_eq!(
            mixed_expression(error.location().unwrap().source().unwrap()),
            expression
        );
        assert_eq!(
            actor.call_with_cancel(read, (&items,), &cancel).unwrap(),
            committed
        );
    }
    let full = actor
        .call_with_cancel(make, (i32::MAX - 1,), &cancel)
        .unwrap();
    let overflow = actor
        .call_with_cancel(select, (&full, 1), &cancel)
        .unwrap_err();
    assert_eq!(overflow.kind(), RuntimeErrorKind::ScriptTrap);
    let at = overflow.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("increment"));
    assert_eq!(at.word_pc(), add_pc);
    assert_eq!(
        actor.call_with_cancel(read, (&full,), &cancel).unwrap(),
        i32::MAX
    );

    let mut shallow = program.runtime(limits);
    let items = shallow.call_with_cancel(make, (0,), &cancel).unwrap();
    shallow.set_public_jit_entries(true);
    shallow.start_backend_observation();
    let denied = shallow
        .call_with_cancel(select, (&items, 1), &cancel)
        .unwrap_err();
    shallow.set_public_jit_entries(false);
    assert_eq!(shallow.take_backend_observation().unwrap().jit, 2);
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    let at = denied.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("selected"));
    assert_eq!(at.word_pc(), limit_pc);
    assert_eq!(
        shallow.call_with_cancel(read, (&items,), &cancel).unwrap(),
        1
    );
}

#[test]
fn linked_reference_buffer_distinguishes_vacancy_from_bounds_and_roots_the_return() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let calls: Vec<_> = instructions(&product, "detach")
        .iter()
        .filter(|op| op.opcode == Opcode::CallNative)
        .map(|op| op.start_pc)
        .collect();
    let [_, write_pc, copy_pc, _, read_pc] = calls[..] else {
        panic!("expected new, write, copy, shift, read")
    };
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let exchange = program
        .bind::<(ArrayRoot<i32>, u64, u64), ArrayRoot<i32>>("retained_element")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8192,
        ..RuntimeLimits::default()
    });
    let item = actor.call_with_cancel(make, (0,), &cancel).unwrap();
    for (write, pick, kind, pc, committed) in [
        (
            1u64 << 32,
            0,
            RuntimeErrorKind::IndexOutOfBounds,
            write_pc,
            1,
        ),
        // The shift uses the same count. Truncating it in copy would
        // move the fault to a later instruction.
        (
            1,
            (1u64 << 32) + 2,
            RuntimeErrorKind::IndexOutOfBounds,
            copy_pc,
            2,
        ),
        // A single copied hole must overwrite the previously occupied slot.
        (1, 1, RuntimeErrorKind::ScriptTrap, read_pc, 3),
    ] {
        let Err(error) = actor.call_with_cancel(exchange, (&item, write, pick), &cancel) else {
            panic!("expected buffer error")
        };
        assert_eq!(error.kind(), kind);
        assert_eq!(error.location().unwrap().word_pc(), pc);
        assert_eq!(
            actor.call_with_cancel(read, (&item,), &cancel).unwrap(),
            committed
        );
    }
    // Copy moves [hole, value, hole] to [hole, hole, value], then a
    // left shift restores it. Replaying either edit loses the sole edge.
    // After detach returns, only the caller result keeps the stored array live.
    let result = actor
        .call_with_cancel(exchange, (&item, 1, 2), &cancel)
        .unwrap();
    assert_eq!(
        actor.call_with_cancel(read, (&result,), &cancel).unwrap(),
        14
    );
    assert_eq!(actor.call_with_cancel(read, (&item,), &cancel).unwrap(), 4);
}

#[test]
fn linked_sqrt_keeps_width_and_signed_zero_on_both_routes() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let small = program
        .bind::<(ArrayRoot<i32>, f32), f32>("small_root")
        .unwrap();
    let wide = program
        .bind::<(ArrayRoot<i32>, f64), f64>("wide_root")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let item = actor.call_with_cancel(make, (0,), &cancel).unwrap();
    for observed in [true, false] {
        let before = actor.jit_entries();
        if observed {
            actor.set_public_jit_entries(true);
            actor.start_backend_observation();
        }
        assert_eq!(
            actor
                .call_with_cancel(small, (&item, -0.0), &cancel)
                .unwrap()
                .to_bits(),
            (-0.0f32).to_bits()
        );
        assert_eq!(
            actor
                .call_with_cancel(small, (&item, 2.0), &cancel)
                .unwrap()
                .to_bits(),
            0x3fb504f3
        );
        assert_eq!(
            actor
                .call_with_cancel(wide, (&item, 2.0), &cancel)
                .unwrap()
                .to_bits(),
            0x3ff6a09e667f3bcd
        );
        assert!(
            actor
                .call_with_cancel(wide, (&item, -1.0), &cancel)
                .unwrap()
                .is_nan()
        );
        if observed {
            actor.set_public_jit_entries(false);
            assert_eq!(actor.take_backend_observation().unwrap().jit, 6);
        }
        // The wide helper has no root bank. Its sealed sqrt expands in
        // both calls unless the explicit public-entry control is active.
        let expected = if observed { 6 } else { 4 };
        assert_eq!(actor.jit_entries() - before, expected);
    }
    assert_eq!(actor.call_with_cancel(read, (&item,), &cancel).unwrap(), 8);
}

#[test]
fn dynamic_closure_selects_live_captures_and_preserves_child_faults() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    opcode_pc(&product, "through", Opcode::CallClosure);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let choose = program
        .bind::<(ArrayRoot<i32>, i32, i32, bool), i32>("choose")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8192,
        ..RuntimeLimits::default()
    });
    let items = actor.call_with_cancel(make, (5,), &cancel).unwrap();
    let before = actor.jit_entries();
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(choose, (&items, 7, 2, true), &cancel)
            .unwrap(),
        16
    );
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 1, 0));
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 3));
    assert_eq!(actor.call(read, (&items,)).unwrap(), 12);
    let before = actor.jit_entries();
    assert_eq!(
        actor
            .call_with_cancel(choose, (&items, 17, 4, false), &cancel)
            .unwrap(),
        13
    );
    assert_eq!(actor.jit_entries() - before, 1);
    let before = actor.jit_entries();
    let error = actor
        .call_with_cancel(choose, (&items, 11, 0, true), &cancel)
        .unwrap_err();
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 3));
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(
        mixed_expression(error.location().unwrap().source().unwrap()),
        "held[0] / divisor"
    );
    assert_eq!(
        actor.call_with_cancel(read, (&items,), &cancel).unwrap(),
        23
    );
    assert_eq!(
        actor
            .call_with_cancel(choose, (&items, 9, 2, true), &cancel)
            .unwrap(),
        37
    );

    // The closure is the only path back to the large original after
    // its capture slot is consumed. Two such arrays cannot coexist.
    let replace = program.bind::<(i32, u64), i32>("replace_capture").unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(replace, (17, 1440)).unwrap(), 22);
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted), (3, 0));
    let before = actor.jit_entries();
    assert_eq!(actor.call(replace, (29, 1440)).unwrap(), 34);
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 3));
    assert_eq!(actor.call(read, (&items,)).unwrap(), 32);

    // Both calls inside compose reach the same dispatch PC with different
    // targets and layouts. The first store must precede the second trap.
    let ratio = program
        .bind::<(ArrayRoot<i32>, i32, i32), i32>("update_ratio")
        .unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(ratio, (&items, 8, 4)).unwrap(), 10);
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted), (6, 0));
    let before = actor.jit_entries();
    let error = actor.call(ratio, (&items, 7, 0)).unwrap_err();
    assert_eq!(actor.jit_entries() - before, 1);
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(
        mixed_expression(error.location().unwrap().source().unwrap()),
        "sum / divisor"
    );
    assert_eq!(actor.call(read, (&items,)).unwrap(), 47);
    assert_eq!(actor.call(ratio, (&items, 3, 2)).unwrap(), 25);

    // Rebind the same literal on the second trip. Each pair shares a
    // live cell and an immutable snapshot of the trip's starting value.
    let steps = program.bind::<(i32,), i32>("captured_steps").unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(steps, (1,)).unwrap(), 27);
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted), (11, 0));
    let before = actor.jit_entries();
    // 2 -> 4 -> 10, then 10 -> 21 -> 52.
    assert_eq!(actor.call(steps, (2,)).unwrap(), 52);
    assert_eq!(actor.jit_entries() - before, 1);
}
