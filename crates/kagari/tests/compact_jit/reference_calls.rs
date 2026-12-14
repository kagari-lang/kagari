use super::{
    compile, function_ref, instructions, link_jit, opcode_pc, release_lowering, warm_inline_call,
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
use kagari_bytecode::word::Opcode;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        executable::ExecutableModule,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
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

const MIXED_URI: &str = "memory:///reference-mixed.kgr";
const MIXED: &str = include_str!("../fixtures/embedding/jit/reference-mixed.kgr");
const HOST_PROVIDER: &str = include_str!("../fixtures/embedding/jit/reference-host-provider.kgr");
const HOST_CLIENT: &str = include_str!("../fixtures/embedding/jit/reference-host-client.kgr");
const RESULT_ORIGIN: &str = include_str!("../fixtures/embedding/jit/reference-result-origin.kgr");
const RESULT_PROTOCOL: &str =
    include_str!("../fixtures/embedding/jit/reference-result-protocol.kgr");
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
    let leaf = product
        .function(function_ref(&product, "leaf"))
        .unwrap()
        .identity
        .clone();
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let caller = program
        .bind::<(ArrayRoot<i32>, ArrayRoot<i32>, i32, bool), ArrayRoot<i32>>("caller")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        frames: 3,
        ..RuntimeLimits::default()
    });

    for (mixed, bump, expected, spare_after) in [(false, 7, 52, 45), (true, 3, 51, 48)] {
        let values = actor.call_with_cancel(make, (10,), &cancel).unwrap();
        let spare = actor.call_with_cancel(make, (20,), &cancel).unwrap();
        let before = actor.jit_entries();
        let Err(error) = actor.call_with_cancel(caller, (&values, &spare, 0, mixed), &cancel)
        else {
            panic!("expected a leaf division trap (mixed={mixed})");
        };
        assert_eq!(actor.jit_entries() - before, 2, "mixed={mixed}");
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
            // Retry with both windows already warm. A direct leaf must
            // materialize its failing frame after the first store.
            let Err(error) = actor.call_with_cancel(caller, (&values, &spare, 0, false), &cancel)
            else {
                panic!("warm leaf should trap");
            };
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
            let at = error.location().unwrap();
            assert_eq!(at.function(), &leaf);
            assert_eq!(at.word_pc(), divide_pc);
            assert_eq!(
                actor.call_with_cancel(read, (&spare,), &cancel).unwrap(),
                20
            );
        }

        // The same actor must fit the retry into three frames. The returned
        // root must alias the original input, not just contain the same value.
        let before = actor.jit_entries();
        let returned = actor
            .call_with_cancel(caller, (&values, &spare, 4, mixed), &cancel)
            .unwrap();
        assert_eq!(actor.jit_entries() - before, 2, "mixed={mixed}");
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
    let stores = [
        ("store_array", Opcode::MakeArrayRef, "[player]"),
        (
            "store_struct",
            Opcode::MakeStruct,
            "Holder { value: player }",
        ),
    ]
    .map(|(name, opcode, expression)| (name, opcode_pc(&product, name, opcode), expression));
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
    let engine = with_jit(engine).unwrap();
    let program = engine.link(product, &cancel).unwrap();
    let scoped = program
        .bind_scoped::<i32, (), i32>("scoped", &schema)
        .unwrap();
    let escape = program
        .bind_scoped::<i32, (), HostRoot<Player>>("escape", &schema)
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        frames: 3,
        ..RuntimeLimits::default()
    });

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
        3,
        "scoped, leaf, and observe enter JIT"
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
    assert_eq!(actor.jit_entries() - before, 3);

    // Preserve the actual Host read, then allow a pure scalar call in its
    // scope. The one-element array also warms the small-object page before
    // the reference constructor probes below.
    let computed = program
        .bind_scoped::<i32, (), i32>("computed", &schema)
        .unwrap();
    actor.start_backend_observation();
    assert_eq!(
        actor
            .scope_host_with_cancel(&computed, &mut hp, (), &cancel)
            .unwrap(),
        18
    );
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

    // Each probe would return a scalar if the allocation succeeded: rejecting
    // a scoped result at the Rust boundary cannot mask a missed storage check.
    for (name, pc, expression) in stores {
        let store = program.bind_scoped::<i32, (), i32>(name, &schema).unwrap();
        let before = actor.jit_entries();
        let error = actor
            .scope_host_with_cancel(&store, &mut hp, (), &cancel)
            .unwrap_err();
        assert_eq!(actor.jit_entries() - before, 1, "{name}");
        assert_eq!(error.kind(), RuntimeErrorKind::EngineFault);
        assert_eq!(
            error.to_string(),
            "direct Host capabilities cannot enter ordinary script storage"
        );
        let location = error.location().unwrap();
        assert_eq!(location.function().declaration.name(), Some(name));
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
    let program = engine.link(product, &cancel).unwrap();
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
fn native_result_propagation_and_explicit_protocol_preserve_the_payload() {
    let cancel = CancellationToken::default();
    let engine = with_jit(core_engine(&cancel).unwrap())
        .unwrap()
        .require_jit_entry();
    // Both enter main and produce. Only explicit calls enter branch and from_residual.
    for (uri, source, entries) in [
        ("memory:///reference-result-origin.kgr", RESULT_ORIGIN, 2),
        (
            "memory:///reference-result-protocol.kgr",
            RESULT_PROTOCOL,
            4,
        ),
    ] {
        let product = compile(uri, source, &cancel);
        opcode_pc(&product, "produce", Opcode::MakeEnum);
        let program = engine.link(product, &cancel).unwrap();
        let mut actor = program.runtime(Default::default());
        let result = actor.run_entry(&cancel).unwrap();
        assert_eq!(actor.jit_entries(), entries, "{uri}");
        let failure = actor.entry_failure(&result).unwrap().expect("outer Err");
        assert_eq!(failure.payload.scalar::<i32>(), Some(7), "{uri}");
    }
}

#[test]
fn reference_micro_workloads_and_their_hot_callees_enter_natively() {
    // Under observation each iteration enters step and source on either branch.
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
                ("string_eq_same_ref", 259, 2),
                ("string_eq_different_length", -259, 2),
                ("string_eq_equal_length", -259, 2),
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
                warm_inline_call(&mut actor, function, &cancel, name, expected, entries)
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
    // The retained first slot grows by 10 plus the current array length.
    assert_eq!(
        actor
            .call_with_cancel(snapshots, (512, 511), &cancel)
            .unwrap(),
        512 * 513 / 2 + 10 * 512 + 512
    );
    assert_eq!(actor.jit_entries(), 9);
}

#[test]
fn enum_slots_preserve_the_sign_bit_and_an_array_between_two_empty_variants() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    opcode_pc(&product, "update", Opcode::GetEnumPayloadRef);
    opcode_pc(&product, "widen", Opcode::GetEnumPayloadScalar);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let carry = program
        .bind::<(ArrayRoot<i32>, i32, u32), i64>("carry")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let array = actor.call_with_cancel(make, (7,), &cancel).unwrap();
    actor.start_backend_observation();
    let total = actor
        .call_with_cancel(carry, (&array, i32::MIN, u32::MAX), &cancel)
        .unwrap();
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!(counts.jit, 6);
    assert_eq!(total, i64::from(i32::MIN) + i64::from(u32::MAX) + 132);
    assert_eq!(
        actor.call_with_cancel(read, (&array,), &cancel).unwrap(),
        i32::MIN
    );
}

#[test]
fn admitted_private_store_precedes_a_later_trap_and_rejects_a_shallow_call() {
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/managed-inline.kgr");
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let write_pc = opcode_pc(&product, "write_read", Opcode::CallDirect);
    let divide_pc = opcode_pc(&product, "write_read", Opcode::NumericBinary);
    let program = link_jit(product, &cancel);
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    let write_read = program.bind::<(i32, i32), i32>("write_read").unwrap();
    let nested = program.bind::<(i32,), i32>("nested").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        frames: 2,
        ..RuntimeLimits::default()
    });
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 17);
    let denied = actor.call_with_cancel(nested, (66,), &cancel).unwrap_err();
    assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
    let at = denied.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("write_read"));
    assert_eq!(at.word_pc(), write_pc);
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 17);
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(write_read, (42, 2), &cancel)
            .unwrap(),
        21
    );
    assert_eq!(actor.take_backend_observation().unwrap().jit, 3);
    let before = actor.jit_entries();
    let trap = actor
        .call_with_cancel(write_read, (-21, 0), &cancel)
        .unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(trap.location().unwrap().word_pc(), divide_pc);
    assert_eq!(
        actor.jit_entries() - before,
        if EXECUTION_CANCELLATION { 3 } else { 1 }
    );
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), -21);

    let apply = program.bind::<(i32, i32), i32>("apply").unwrap();
    actor.start_backend_observation();
    assert_eq!(actor.call_with_cancel(apply, (10, 4), &cancel).unwrap(), 25);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 3);
    let before = actor.jit_entries();
    assert_eq!(actor.call_with_cancel(apply, (-11, 5), &cancel).unwrap(), 3);
    // The inherited method has the same ordinal in a different view.
    assert_eq!(
        actor.jit_entries() - before,
        if EXECUTION_CANCELLATION { 3 } else { 2 }
    );
}

#[test]
fn only_an_admitted_single_use_getter_can_skip_physical_storage() {
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/managed-inline.kgr");
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let pc = opcode_pc(&product, "fresh", Opcode::MakeStruct);
    let call = opcode_pc(&product, "fresh", Opcode::CallDirect);
    let program = link_jit(product, &cancel);
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    let fresh = program.bind::<(i32,), i32>("fresh").unwrap();
    let twice = program.bind::<(i32,), i32>("twice").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 16,
        ..RuntimeLimits::default()
    });
    // Warm the call windows and keep the only physical slot live.
    assert_eq!(actor.call_with_cancel(inspect, (), &cancel).unwrap(), 17);
    actor.start_backend_observation();
    let error = actor.call_with_cancel(fresh, (71,), &cancel).unwrap_err();
    assert_eq!(actor.take_backend_observation().unwrap().jit, 1);
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.location().unwrap().word_pc(), pc);
    let result = actor.call_with_cancel(fresh, (-82,), &cancel);
    if EXECUTION_CANCELLATION {
        assert_eq!(
            result.unwrap_err().kind(),
            RuntimeErrorKind::ResourceLimitExceeded
        );
    } else {
        assert_eq!(result.unwrap(), -82);
    }
    assert_eq!(
        actor
            .call_with_cancel(twice, (42,), &cancel)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ResourceLimitExceeded
    );
    let mut roomy = program.runtime(RuntimeLimits::default());
    assert_eq!(roomy.call_with_cancel(fresh, (71,), &cancel).unwrap(), 71);
    assert_eq!(roomy.call_with_cancel(twice, (-12,), &cancel).unwrap(), -24);
    let earlier = program.bind::<(i32,), i32>("earlier").unwrap();
    assert_eq!(roomy.call_with_cancel(earlier, (91,), &cancel).unwrap(), 13);
    let mut shallow = program.runtime(RuntimeLimits {
        frames: 1,
        ..RuntimeLimits::default()
    });
    let failure = shallow.call_with_cancel(fresh, (37,), &cancel).unwrap_err();
    assert_eq!(failure.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(failure.location().unwrap().word_pc(), call);
}

#[test]
fn promoted_reference_join_preserves_the_selected_child_identity() {
    const SOURCE: &str = include_str!("../fixtures/embedding/jit/managed-inline.kgr");
    let cancel = CancellationToken::default();
    let product = compile("memory:///managed-inline.kgr", SOURCE, &cancel);
    let program = link_jit(product, &cancel);
    let update = program.bind::<(bool,), i32>("update_selected").unwrap();
    // Both mutable children fit. Either cursor would exceed the quota.
    // The read-only helper must see the same child after the branch.
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 32,
        ..Default::default()
    });
    for (second, score) in [(false, 72), (true, 17)] {
        assert_eq!(
            actor.call_with_cancel(update, (second,), &cancel).unwrap(),
            score
        );
    }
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
    actor.start_backend_observation();
    assert_eq!(
        actor.call_with_cancel(routed, (false,), &cancel).unwrap(),
        72
    );
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 7, 0));
    let before = actor.jit_entries();
    assert_eq!(
        actor.call_with_cancel(routed, (true,), &cancel).unwrap(),
        77
    );
    assert_eq!(
        actor.jit_entries() - before,
        if EXECUTION_CANCELLATION { 7 } else { 5 }
    );
}

#[test]
fn pending_callers_preserve_temporaries_and_publish_before_collection() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let pc = opcode_pc(&product, "consume", Opcode::NumericBinary);
    let array_pc = opcode_pc(&product, "consume", Opcode::MakeArrayRef);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let handoff = program
        .bind::<(ArrayRoot<i32>, i32), ArrayRoot<i32>>("handoff")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        frames: 3,
        max_heap_bytes: 32 * 1024,
        ..RuntimeLimits::default()
    });
    let spare = actor.call_with_cancel(make, (10,), &cancel).unwrap();
    actor.start_backend_observation();
    let first = actor
        .call_with_cancel(handoff, (&spare, 5), &cancel)
        .unwrap();
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 5, 0));
    assert_eq!(
        actor.call_with_cancel(read, (&first,), &cancel).unwrap(),
        20
    );
    assert_eq!(
        actor.call_with_cancel(read, (&spare,), &cancel).unwrap(),
        19
    );
    let before = actor.jit_entries();
    let Err(error) = actor.call_with_cancel(handoff, (&spare, 0), &cancel) else {
        panic!("expected checked division failure")
    };
    assert_eq!(actor.jit_entries() - before, 5);
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    let site = error.location().unwrap();
    assert_eq!(site.function().declaration.name(), Some("consume"));
    assert_eq!(site.word_pc(), pc);
    assert_eq!(
        actor.call_with_cancel(read, (&spare,), &cancel).unwrap(),
        22
    );
    let next = actor
        .call_with_cancel(handoff, (&spare, 3), &cancel)
        .unwrap();
    assert_eq!(
        actor.call_with_cancel(read, (&spare,), &cancel).unwrap(),
        35
    );
    assert_eq!(actor.call_with_cancel(read, (&next,), &cancel).unwrap(), 20);
    assert_eq!(
        actor.call_with_cancel(read, (&first,), &cancel).unwrap(),
        20
    );

    // Three packed arrays and the mixed Saved tail fit exactly.
    // Its reference array must fail before any change to spare.
    let mut tight = program.runtime(RuntimeLimits {
        max_heap_bytes: 80,
        ..RuntimeLimits::default()
    });
    let held = tight.call_with_cancel(make, (9,), &cancel).unwrap();
    for _ in 0..2 {
        let Err(error) = tight.call_with_cancel(handoff, (&held, 1), &cancel) else {
            panic!("expected quota failure at the reference array")
        };
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        assert_eq!(error.location().unwrap().word_pc(), array_pc);
        assert_eq!(tight.call_with_cancel(read, (&held,), &cancel).unwrap(), 9);
    }
}

#[test]
fn guarded_branch_restores_the_exact_call_without_repeating_a_prior_write() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let pc = opcode_pc(&product, "attempt", Opcode::CallDirect);
    let nested = opcode_pc(&product, "select_wrapper", Opcode::CallDirect);
    let add = opcode_pc(&product, "select_value", Opcode::AddI32);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let attempt = program
        .bind::<(ArrayRoot<i32>, u64, i32, bool), i32>("attempt")
        .unwrap();
    for (frames, caller, call_pc) in [(1, "attempt", pc), (2, "select_wrapper", nested)] {
        let mut actor = program.runtime(RuntimeLimits {
            frames,
            ..Default::default()
        });
        let items = actor.call_with_cancel(make, (9,), &cancel).unwrap();
        assert_eq!(
            actor
                .call_with_cancel(attempt, (&items, 1, 1, false), &cancel)
                .unwrap(),
            10
        );
        let denied = actor
            .call_with_cancel(attempt, (&items, 1, 1, true), &cancel)
            .unwrap_err();
        assert_eq!(denied.kind(), RuntimeErrorKind::StackOverflow);
        let at = denied.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some(caller));
        assert_eq!(at.word_pc(), call_pc);
        assert_eq!(
            actor.call_with_cancel(read, (&items,), &cancel).unwrap(),
            11
        );
    }

    let mut actor = program.runtime(RuntimeLimits {
        frames: 3,
        ..Default::default()
    });
    let items = actor.call_with_cancel(make, (1,), &cancel).unwrap();
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(attempt, (&items, 0, 1, true), &cancel)
            .unwrap(),
        3
    );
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
    assert_eq!(
        actor.jit_entries() - before,
        if EXECUTION_CANCELLATION { 3 } else { 1 }
    );
    let bounds = actor
        .call_with_cancel(attempt, (&items, 1 << 32, -3, true), &cancel)
        .unwrap_err();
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
        assert_eq!(
            actor.jit_entries() - before,
            if observed || EXECUTION_CANCELLATION {
                3
            } else {
                1
            }
        );
        if observed {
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
fn installed_buffer_read_preserves_the_native_failure_pc_and_recovers() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let mut calls = instructions(&product, "from_buffer")
        .iter()
        .filter(|op| op.opcode == Opcode::CallNative);
    let new_pc = calls.next().unwrap().start_pc;
    let read_pc = calls.next_back().unwrap().start_pc;
    let program = link_jit(product, &cancel);
    let from_buffer = program.bind::<(u64, u64), i32>("from_buffer").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        frames: 1,
        ..Default::default()
    });
    // The installed scalar Buffer adapter needs no child frame.
    // A failed fast bounds check must use the original Native call PC.
    assert_eq!(
        actor
            .call_with_cancel(from_buffer, (2, 1), &cancel)
            .unwrap(),
        -128
    );
    // A populated page must not turn an oversized capacity into a small Buffer.
    let oversized = actor
        .call_with_cancel(from_buffer, ((1u64 << 32) + 2, 1), &cancel)
        .unwrap_err();
    assert_eq!(oversized.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(oversized.location().unwrap().word_pc(), new_pc);
    assert_eq!(
        actor
            .call_with_cancel(from_buffer, (2, 0), &cancel)
            .unwrap(),
        0
    );
    let bounds = actor
        .call_with_cancel(from_buffer, (2, (1u64 << 32) + 1), &cancel)
        .unwrap_err();
    assert_eq!(bounds.kind(), RuntimeErrorKind::IndexOutOfBounds);
    assert_eq!(bounds.location().unwrap().word_pc(), read_pc);
    assert_eq!(
        mixed_expression(bounds.location().unwrap().source().unwrap()),
        "buffer.read(index)"
    );
    assert_eq!(
        actor
            .call_with_cancel(from_buffer, (2, 1), &cancel)
            .unwrap(),
        -128
    );
}

#[test]
fn nested_substitutions_share_the_outer_miss_and_preserve_both_commits() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let limit_pc = opcode_pc(&product, "selected", Opcode::CallDirect);
    let add_pc = opcode_pc(&product, "increment", Opcode::AddI32Imm);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let select = program
        .bind::<(ArrayRoot<i32>, u64), i32>("guarded_buffer")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        frames: 3,
        ..Default::default()
    });
    let items = actor.call_with_cancel(make, (0,), &cancel).unwrap();
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(select, (&items, 1), &cancel)
            .unwrap(),
        2
    );
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted), (4, 0));
    let before = actor.jit_entries();
    assert_eq!(
        actor
            .call_with_cancel(select, (&items, 1), &cancel)
            .unwrap(),
        3
    );
    assert_eq!(
        actor.jit_entries() - before,
        if EXECUTION_CANCELLATION { 3 } else { 1 }
    );

    // The caller's increment precedes both misses. Only the logical bounds
    // failure also runs the mutation in the block ending in a trap.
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

    let mut shallow = program.runtime(RuntimeLimits {
        frames: 2,
        ..Default::default()
    });
    let items = shallow.call_with_cancel(make, (0,), &cancel).unwrap();
    let denied = shallow
        .call_with_cancel(select, (&items, 1), &cancel)
        .unwrap_err();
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
    let [_, write_pc, read_pc] = calls[..] else {
        panic!("expected new, write, read")
    };
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let exchange = program
        .bind::<(ArrayRoot<i32>, u64, u64), ArrayRoot<i32>>("retained_element")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        frames: 2,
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
        (1, 0, RuntimeErrorKind::ScriptTrap, read_pc, 2),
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
    // After detach returns, only the caller result keeps the stored array live.
    let result = actor
        .call_with_cancel(exchange, (&item, 1, 1), &cancel)
        .unwrap();
    assert_eq!(
        actor.call_with_cancel(read, (&result,), &cancel).unwrap(),
        13
    );
    assert_eq!(actor.call_with_cancel(read, (&item,), &cancel).unwrap(), 3);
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
        if observed {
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
            assert_eq!(actor.take_backend_observation().unwrap().jit, 4);
        }
    }
    assert_eq!(actor.call_with_cancel(read, (&item,), &cancel).unwrap(), 8);
}

#[test]
fn dynamic_closure_selects_live_captures_and_publishes_a_failing_child() {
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
        frames: 3,
        max_heap_bytes: 8192,
        ..RuntimeLimits::default()
    });
    let items = actor.call_with_cancel(make, (5,), &cancel).unwrap();
    actor.start_backend_observation();
    assert_eq!(
        actor
            .call_with_cancel(choose, (&items, 7, 2, true), &cancel)
            .unwrap(),
        16
    );
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted), (3, 0));
    let before = actor.jit_entries();
    assert_eq!(
        actor
            .call_with_cancel(choose, (&items, 17, 4, false), &cancel)
            .unwrap(),
        13
    );
    assert_eq!(
        actor.jit_entries() - before,
        if EXECUTION_CANCELLATION { 3 } else { 2 }
    );
    let error = actor
        .call_with_cancel(choose, (&items, 11, 0, true), &cancel)
        .unwrap_err();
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
}
