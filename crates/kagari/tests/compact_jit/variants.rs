//! Scalar components and managed variants across native call boundaries.
use super::{
    MIXED, MIXED_URI, compile, counted_entries, function_ref, instructions, link_jit, opcode_pc,
};
use kagari::{
    JitMode,
    engine::{
        core_engine,
        source::{ArtifactOptions, SourceSession, export},
        with_jit,
    },
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_bytecode::{artifact::CompactArtifact, native::jit, word::Opcode};
use kagari_codegen::compact::graph::{Binding, EditCost, Graph, OptConfig};
use kagari_exec::{
    jit::{ConstructorKind, EnumOp, Home, JitInstruction},
    layout::transport::GroupLayout,
};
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
            with_jit(engine, JitMode::Eager).unwrap()
        } else {
            engine
        };
        let new_pc = opcode_pc(&product, "shifted", Opcode::CallNative);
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

        // The two slots consume the owner's entire allocation class. Both
        // routes move components directly, without a live element wrapper.
        let shifted = program.bind::<(u64, u64, bool), u64>("shifted").unwrap();
        if usize::BITS == 64 {
            let mut short = program.runtime(RuntimeLimits {
                max_heap_bytes: 31,
                ..Default::default()
            });
            let fault = short.call(shifted, (9, 0, false)).unwrap_err();
            assert_eq!(fault.kind(), RuntimeErrorKind::ResourceLimitExceeded);
            assert_eq!(fault.location().unwrap().word_pc(), new_pc);
        }
        let mut tight = program.runtime(RuntimeLimits {
            max_heap_bytes: if usize::BITS == 64 { 32 } else { 256 },
            ..Default::default()
        });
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
        .bind_struct_as::<(u64,)>("flags", "Flags", &[])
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
        let Err(error) = tight.call_struct_with_cancel(&make, (9,), cancel) else {
            panic!("nine flags and their owner fit in the two-slot budget");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        let flags = tight.call_struct_with_cancel(&make, (8,), cancel).unwrap();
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
        let flags = actor.call_struct_with_cancel(&make, (8,), cancel).unwrap();
        assert!(actor.call_method(&flags, &snapshot, (3,)).unwrap());
    }

    let mut actor = program.runtime(Default::default());
    let flags = actor.call_struct_with_cancel(&make, (8,), cancel).unwrap();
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
        assert_eq!(actor.jit_entries() - before, 1);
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

    // A move across both indexed storage formats must preserve every
    // bit, including the sign of zero and the payload of a quiet NaN.
    let copy = program.bind::<(f32, u64), f32>("copy_sample").unwrap();
    let before = actor.jit_entries();
    for value in [-0.0f32, f32::from_bits(0x7fc0_5381)] {
        let result = actor.call(copy, (value, 1)).unwrap();
        assert_eq!(result.to_bits(), value.to_bits());
    }
    assert_eq!(actor.call(copy, (3.0, 0)).unwrap().to_bits(), 0);
    assert_eq!(actor.jit_entries() - before, if jit { 3 } else { 0 });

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
    let engine = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
        .unwrap()
        .require_jit_entry();
    // Both enter main and produce. Only explicit calls enter branch and from_residual.
    for (uri, source, entries, physical) in [
        ("memory:///reference-result-origin.kgr", RESULT_ORIGIN, 2, 1),
        (
            "memory:///reference-result-protocol.kgr",
            RESULT_PROTOCOL,
            4,
            3,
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
            let result = actor.run_entry_with_cancel(&cancel).unwrap();
            let expected = if observed {
                actor.set_public_jit_entries(false);
                assert_eq!(actor.take_backend_observation().unwrap().jit, entries);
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
fn enum_returns_keep_checked_effects_before_selecting_the_caller_edge() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let divide = opcode_pc(&product, "picked", Opcode::NumericBinary);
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
    assert_eq!(actor.jit_entries() - before, 2);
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

#[test]
fn repeated_inline_scopes_keep_distinct_tuple_lanes_and_eliminate_private_storage() {
    let source = include_str!("../fixtures/embedding/jit/inline-components.kgr");
    let cancel = CancellationToken::default();
    // Keep MIR projections in the Compact input so only the shared
    // post-verification passes can eliminate the managed constructor.
    let checked = SourceSession::core(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("memory:///inline-components.kgr", source))
        .unwrap();
    let artifact = export(
        &checked,
        ArtifactOptions {
            lowering: Default::default(),
            retain_source: false,
        },
    )
    .unwrap();
    let bytes = artifact.to_bytes(&cancel).unwrap();
    let (product, _) = artifact.into_parts();
    let caller = function_ref(&product, "total").index();
    let child = function_ref(&product, "component").index();
    let (_, image) = product
        .prepare_for_link(false, true, &Default::default(), &cancel, |product| {
            Ok::<_, Cancelled>(jit::project_image(product, &cancel).unwrap())
        })
        .unwrap();
    let original = image[child].as_ref().unwrap();
    assert!(image[caller].as_ref().unwrap().ssa.applications.is_none());
    let pair = original
        .ssa
        .applications
        .as_ref()
        .unwrap()
        .groups
        .iter()
        .find(|g| matches!(g.layout, GroupLayout::Tuple(_)))
        .unwrap();
    let lanes = original
        .ssa
        .homes
        .iter()
        .enumerate()
        .filter_map(|(id, home)| {
            matches!(home, Home::Scalar(n) if *n == pair.first || *n == pair.first + 1)
                .then_some(id as u32)
        })
        .collect::<Vec<_>>();
    assert!(lanes.len() >= 2);
    // Four scalars exceed the native handoff bound. This constructor
    // must reach escape analysis through the ordinary managed projection.
    let mut instructions = original.blocks.iter().flat_map(|b| &b.instructions);
    assert!(instructions.any(|op| {
        matches!(op, JitInstruction::Construct(site)
            if site.kind == ConstructorKind::Tuple && site.args.scalars.count == 4)
    }));
    // Give both unoptimized copies room here. Runtime below uses its
    // normal budget, so residual calls still have to scalarize locally.
    let limits = OptConfig {
        growth: 2048,
        ..Default::default()
    };
    let mut graph = Graph::optimized(&image, limits, Binding::Current, &cancel).unwrap();
    let body = graph.bodies()[caller].as_ref().unwrap();
    let scopes = body
        .ssa
        .working
        .scopes
        .iter()
        .filter(|s| s.target == child)
        .collect::<Vec<_>>();
    let [first, second] = scopes.as_slice() else {
        panic!("missing expansions {scopes:?}")
    };
    for id in lanes {
        let a = first.definition(id, &body.ssa.operands).unwrap();
        let b = second.definition(id, &body.ssa.operands).unwrap();
        assert_ne!(a, b);
        for local in [a, b] {
            assert_eq!(body.value_type(local), original.value_type(id));
        }
    }
    // Both tag and payload are u64. Their roles are still distinct.
    let err = graph
        .edit(caller, EditCost::default(), &cancel, |candidate, _| {
            let replaced = candidate
                .blocks
                .iter_mut()
                .flat_map(|b| &mut b.instructions)
                .find_map(|op| {
                    let JitInstruction::Enum {
                        operation:
                            EnumOp::PairPayload {
                                receiver, payload, ..
                            },
                        ..
                    } = op
                    else {
                        return None;
                    };
                    *payload = *receiver;
                    Some(())
                });
            assert!(replaced.is_some());
        })
        .unwrap_err();
    assert!(err.diagnostics[0].message.contains("origin"));
    let (product, sources) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(sources.is_none());
    let program = link_jit(product, &cancel);
    let total = program.bind::<(u64, u64), u64>("total").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 0,
        ..Default::default()
    });
    actor.start_backend_observation();
    // 19 + 2 * 27. Reversing the pair fields would give 69.
    assert_eq!(actor.call(total, (3, 7)).unwrap(), 73);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.jit, counts.interpreted), (1, 0));
}
