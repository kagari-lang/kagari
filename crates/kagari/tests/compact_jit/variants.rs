//! Immediate, direct and propagated variants across native call boundaries.
use super::{MIXED, MIXED_URI, compile, counted_entries, function_ref, link_jit, opcode_pc};
use kagari::engine::{core_engine, with_jit};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit::{self, CallPolicy},
    word::Opcode,
};
use kagari_codegen::compact::effects;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{ArrayRoot, RuntimeLimits},
    error::RuntimeErrorKind,
};

const RESULT_ORIGIN: &str = include_str!("../fixtures/embedding/jit/reference-result-origin.kgr");
const RESULT_PROTOCOL: &str =
    include_str!("../fixtures/embedding/jit/reference-result-protocol.kgr");

#[test]
fn native_result_propagation_and_explicit_protocol_preserve_the_payload() {
    let cancel = CancellationToken::default();
    let engine = with_jit(core_engine(&cancel).unwrap())
        .unwrap()
        .require_jit_entry();
    // Both enter main and produce. Only explicit calls enter branch and from_residual.
    for (uri, source, entries, physical) in [
        ("memory:///reference-result-origin.kgr", RESULT_ORIGIN, 2, 1),
        (
            "memory:///reference-result-protocol.kgr",
            RESULT_PROTOCOL,
            4,
            2,
        ),
    ] {
        let product = compile(uri, source, &cancel);
        opcode_pc(&product, "produce", Opcode::MakeEnum);
        let program = engine.link(product, &cancel).unwrap();
        let mut actor = program.runtime(Default::default());
        actor.start_backend_observation();
        for observed in [true, false] {
            let before = actor.jit_entries();
            let result = actor.run_entry(&cancel).unwrap();
            let expected = if observed {
                assert_eq!(actor.take_backend_observation().unwrap().jit, entries);
                entries
            } else if EXECUTION_CANCELLATION {
                entries
            } else {
                counted_entries(1, physical)
            };
            assert_eq!(actor.jit_entries() - before, expected, "{uri}");
            let failure = actor.entry_failure(&result).unwrap().expect("outer Err");
            assert_eq!(failure.payload.scalar::<i32>(), Some(7), "{uri}");
        }
    }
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

    // Only the unobserved call may bypass staging. Its later alias
    // must refer to the new array even after repeating earlier inputs.
    let other = actor.call_with_cancel(make, (5,), &cancel).unwrap();
    let before = actor.jit_entries();
    let total = actor
        .call_with_cancel(carry, (&other, -7, 13), &cancel)
        .unwrap();
    assert!(actor.jit_entries() > before);
    assert_eq!(total, 138);
    assert_eq!(
        actor.call_with_cancel(read, (&other,), &cancel).unwrap(),
        -7
    );
    assert_eq!(
        actor.call_with_cancel(read, (&array,), &cancel).unwrap(),
        i32::MIN
    );
}

#[test]
fn returned_variants_keep_checked_effects_before_selecting_the_caller_edge() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let call = opcode_pc(&product, "choose_number", Opcode::CallDirect);
    let divide = opcode_pc(&product, "picked", Opcode::NumericBinary);
    for policy in [CallPolicy::Canonical, CallPolicy::Inline] {
        let image = jit::project_image(&product, policy, &cancel).unwrap();
        let summaries = effects::summarize(&image, &cancel).unwrap().bodies;
        let facts = |name| &summaries[function_ref(&product, name).index()];
        assert_eq!(
            facts("choose_number")
                .guards
                .variant_branch(call)
                .map(|test| test.tag),
            Some(0)
        );
        assert_eq!(facts("picked").returned_variants.len(), 2);
        assert!(facts("opaque").returned_variants.is_empty());
    }

    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let pick = program
        .bind::<(ArrayRoot<i32>, i32, u32, i32), i64>("choose_number")
        .unwrap();
    let forward = program
        .bind::<(u32, bool), i64>("forwarded_number")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let items = actor.call(make, (0,)).unwrap();
    let args = |n| (&items, i32::MIN, u32::MAX, n);
    actor.start_backend_observation();
    assert_eq!(actor.call(pick, args(2)).unwrap(), i64::from(i32::MIN));
    assert_eq!(actor.take_backend_observation().unwrap().jit, 2);
    let before = actor.jit_entries();
    assert_eq!(actor.call(pick, args(-1)).unwrap(), i64::from(u32::MAX));
    assert_eq!(actor.call(pick, args(4)).unwrap(), i64::from(i32::MIN));
    assert_eq!(
        actor.jit_entries() - before,
        if EXECUTION_CANCELLATION { 4 } else { 2 }
    );
    assert_eq!(actor.call(read, (&items,)).unwrap(), 8);
    let err = actor.call(pick, args(0)).unwrap_err();
    assert_eq!(err.kind(), RuntimeErrorKind::ScriptTrap);
    let at = err.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("picked"));
    assert_eq!(at.word_pc(), divide);
    assert_eq!(actor.call(read, (&items,)).unwrap(), 9);
    assert_eq!(
        actor.call(forward, (u32::MAX, true)).unwrap(),
        i64::from(u32::MAX)
    );
    assert_eq!(actor.call(forward, (u32::MAX, false)).unwrap(), -1);
}
