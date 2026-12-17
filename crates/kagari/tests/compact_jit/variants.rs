//! Immediate, direct and propagated variants across native call boundaries.
use super::{
    MIXED, MIXED_URI, compile, counted_entries, function_ref, instructions, link_jit, opcode_pc,
};
use kagari::engine::{
    core_engine,
    source::{SourceSession, export},
    with_jit,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::jit::{self, CallPolicy},
    word::Opcode,
};
use kagari_codegen::compact::{effects, graph::Graph};
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{ArrayRoot, Program, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;

const RESULT_ORIGIN: &str = include_str!("../fixtures/embedding/jit/reference-result-origin.kgr");
const RESULT_PROTOCOL: &str =
    include_str!("../fixtures/embedding/jit/reference-result-protocol.kgr");

#[test]
fn linked_buffer_variants_share_the_original_allocation_across_calls() {
    let cancel = CancellationToken::default();
    let source = include_str!("../fixtures/embedding/jit/buffer-variants.kgr");
    let checked = SourceSession::core(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("memory:///buffer-variants.kgr", source))
        .unwrap();
    let bytes = export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    for jit in [false, true] {
        let (product, sources) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(sources.is_none());
        let engine = core_engine(&cancel).unwrap();
        let engine = if jit {
            with_jit(engine).unwrap()
        } else {
            engine
        };
        let make_pc = opcode_pc(&product, "shifted", Opcode::MakeEnum);
        let read_pc = instructions(&product, "shifted")
            .iter()
            .rfind(|op| op.opcode == Opcode::CallNative)
            .unwrap()
            .start_pc;
        let prefix_pc = opcode_pc(&product, "snapshot", Opcode::CallNative);
        let program = engine.link(product, &cancel).unwrap();
        let update = program.bind::<(bool, i32), i32>("update").unwrap();
        let nested = program.bind::<(), bool>("nested").unwrap();
        let fresh = program.bind::<(), bool>("fresh").unwrap();
        // Only the one-element Buffer fits on a direct target. A wrapper
        // for either Some or Ready would exceed the quota while it is live.
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: if usize::BITS == 64 { 16 } else { 256 },
            ..Default::default()
        });
        actor.set_public_jit_entries(true);
        actor.start_backend_observation();
        assert_eq!(actor.call(update, (true, 41)).unwrap(), 41);
        actor.set_public_jit_entries(false);
        let counts = actor.take_backend_observation().unwrap();
        // Observed execution must enter update, wrap and forward.
        assert_eq!(
            (counts.interpreted, counts.jit),
            if jit { (0, 3) } else { (3, 0) }
        );
        assert_eq!(actor.call(update, (false, 55)).unwrap(), 7);
        assert_eq!(actor.call(update, (true, -3)).unwrap(), -3);
        assert!(actor.call(nested, ()).unwrap());
        let mut actor = program.runtime(Default::default());
        assert!(actor.call(fresh, ()).unwrap());
        check_buffer_elements(&program, prefix_pc, jit, &cancel);

        // Two wide slots fill the owner's 32-byte allocation class.
        // Native code transfers components. The VM needs a canonical
        // Some(u64) until the Buffer consumes its operand.
        let shifted = program.bind::<(u64, u64, bool), u64>("shifted").unwrap();
        let mut tight = program.runtime(RuntimeLimits {
            max_heap_bytes: if usize::BITS == 64 { 32 } else { 256 },
            ..Default::default()
        });
        if !jit && usize::BITS == 64 {
            let fault = tight.call(shifted, (9, 0, false)).unwrap_err();
            assert_eq!(fault.kind(), RuntimeErrorKind::ResourceLimitExceeded);
            assert_eq!(fault.location().unwrap().word_pc(), make_pc);
            tight = program.runtime(RuntimeLimits {
                max_heap_bytes: 48,
                ..Default::default()
            });
        }
        assert_eq!(tight.call(shifted, (9, 0, false)).unwrap(), 7);
        assert_eq!(tight.jit_entries(), u64::from(jit));
        for (index, kind) in [
            (1, RuntimeErrorKind::ScriptTrap),
            (1u64 << 32, RuntimeErrorKind::IndexOutOfBounds),
        ] {
            let fault = tight.call(shifted, (9, index, true)).unwrap_err();
            assert_eq!(fault.kind(), kind);
            assert_eq!(fault.location().unwrap().word_pc(), read_pc);
        }
        assert_eq!(tight.call(shifted, (u64::MAX, 1, false)).unwrap(), u64::MAX);
    }
}

fn check_buffer_elements(
    program: &Program,
    prefix_pc: usize,
    jit: bool,
    cancel: &CancellationToken,
) {
    let make = program
        .bind_struct::<(u64,)>("flags", "Flags", &[])
        .unwrap();
    let flag = program
        .bind_method::<(u64,), i32>("Flags", &[], "flag", &[])
        .unwrap();
    let duplicate = program
        .bind_method::<(u64,), ()>("Flags", &[], "duplicate", &[])
        .unwrap();
    let compact = program
        .bind_method::<(), ()>("Flags", &[], "compact", &[])
        .unwrap();
    let snapshot = program
        .bind_method::<(u64,), bool>("Flags", &[], "snapshot", &[])
        .unwrap();
    let glyph = program.bind::<(u64,), char>("glyph").unwrap();
    if usize::BITS == 64 {
        // Two 16-byte slots hold Flags and its eight one-byte elements.
        // The ninth crosses the Buffer's size class. No array fits while
        // both slots are live, so a hole must fail before allocation.
        let mut tight = program.runtime(RuntimeLimits {
            max_heap_bytes: 32,
            ..Default::default()
        });
        let Err(error) = tight.call_struct(&make, (9,), cancel) else {
            panic!("nine flags and their owner fit in the two-slot budget");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        let flags = tight.call_struct(&make, (8,), cancel).unwrap();
        for (count, kind) in [
            (4, RuntimeErrorKind::ScriptTrap),
            (3, RuntimeErrorKind::ResourceLimitExceeded),
        ] {
            let error = tight.call_method(&flags, &snapshot, (count,)).unwrap_err();
            assert_eq!(error.kind(), kind);
            assert_eq!(error.location().unwrap().word_pc(), prefix_pc);
            assert_eq!(tight.call_method(&flags, &flag, (1,)).unwrap(), 0);
        }
    }

    if usize::BITS == 64 {
        // The snapshot has room for one more 16-byte owner, including
        // its initialized three-byte tail. A pointer tail would exceed it.
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 48,
            ..Default::default()
        });
        let flags = actor.call_struct(&make, (8,), cancel).unwrap();
        assert!(actor.call_method(&flags, &snapshot, (3,)).unwrap());
    }

    let mut actor = program.runtime(Default::default());
    let flags = actor.call_struct(&make, (8,), cancel).unwrap();
    assert_eq!(actor.jit_entries(), u64::from(jit));
    let error = actor.call_method(&flags, &duplicate, (8,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    // The source fits, the destination does not. No prefix may have moved.
    for (index, expected) in [(0, -1), (1, 0), (2, 1)] {
        assert_eq!(
            actor.call_method(&flags, &flag, (index,)).unwrap(),
            expected
        );
    }
    actor.call_method(&flags, &duplicate, (3,)).unwrap();
    for (index, expected) in [(1, -1), (2, 0), (3, 1)] {
        assert_eq!(
            actor.call_method(&flags, &flag, (index,)).unwrap(),
            expected
        );
    }
    actor.call_method(&flags, &compact, ()).unwrap();
    let tail = actor.call_method(&flags, &flag, (3,)).unwrap_err();
    assert_eq!(tail.kind(), RuntimeErrorKind::ScriptTrap);
    assert!(actor.call_method(&flags, &snapshot, (3,)).unwrap());
    let released = actor.call_method(&flags, &flag, (1,)).unwrap_err();
    assert_eq!(released.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(actor.call_method(&flags, &flag, (2,)).unwrap(), 1);

    // Forward the physical byte before testing the vacancy through
    // another argument. A miss at a different hole commits the write.
    let fill = program
        .bind_method::<(bool, u64), bool>("Flags", &[], "fill", &[])
        .unwrap();
    let before = actor.jit_entries();
    assert!(actor.call_method(&flags, &fill, (true, 1)).unwrap());
    if jit {
        assert_eq!(
            actor.jit_entries() - before,
            if EXECUTION_CANCELLATION { 2 } else { 1 }
        );
    }
    let miss = actor.call_method(&flags, &fill, (false, 3)).unwrap_err();
    assert_eq!(miss.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(
        miss.location().unwrap().function().declaration.name(),
        Some("stage")
    );
    assert_eq!(actor.call_method(&flags, &flag, (1,)).unwrap(), 0);

    // The same allocating site produces a shorter Buffer each time.
    // The previous owner must keep its own bound through the last read.
    let shrink = program.bind::<(u64,), i32>("shrink").unwrap();
    assert_eq!(actor.call(shrink, (0,)).unwrap(), 14);
    assert_eq!(
        actor.call(shrink, (1,)).unwrap_err().kind(),
        RuntimeErrorKind::IndexOutOfBounds
    );

    // Six four-byte codes and the header fit one 32-byte slot. The
    // payload interval sits between two distinct empty variants.
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: if usize::BITS == 64 { 32 } else { 256 },
        ..Default::default()
    });
    for (index, expected) in [(0, '['), (1, ']'), (2, '\0'), (5, char::MAX)] {
        assert_eq!(actor.call(glyph, (index,)).unwrap(), expected);
    }
    let hole = actor.call(glyph, (3,)).unwrap_err();
    assert_eq!(hole.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(actor.jit_entries(), if jit { 5 } else { 0 });
}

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
        actor.set_public_jit_entries(true);
        actor.start_backend_observation();
        for observed in [true, false] {
            let before = actor.jit_entries();
            let result = actor.run_entry(&cancel).unwrap();
            let expected = if observed {
                actor.set_public_jit_entries(false);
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
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    let total = actor
        .call_with_cancel(carry, (&array, i32::MIN, u32::MAX), &cancel)
        .unwrap();
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!(counts.jit, 6);
    assert_eq!(total, i64::from(i32::MIN) + i64::from(u32::MAX) + 132);
    assert_eq!(
        actor.call_with_cancel(read, (&array,), &cancel).unwrap(),
        i32::MIN
    );

    // The private call may bypass staging. Its later alias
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
        let graph = Graph::new(&image, Default::default(), &cancel).unwrap();
        let summaries = effects::summarize(&graph, &cancel).unwrap().bodies;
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
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(pick, args(2)).unwrap(), i64::from(i32::MIN));
    actor.set_public_jit_entries(false);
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
