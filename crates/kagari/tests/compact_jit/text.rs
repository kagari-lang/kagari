//! Installed text operations and flat UTF-8 comparison on compiled entries.
use super::{compile, core_engine, counted_entries, instructions, link_jit, opcode_pc};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{verify::VerifiedCompactProgram, word::Opcode};
use kagari_exec::heap::TEXT_BATCH_BYTES;
use kagari_runtime::{
    compact::{RuntimeLimits, StringRoot, gc_stress::Schedule},
    error::RuntimeErrorKind,
};
use std::num::NonZeroU64;

#[test]
fn installed_string_operations_preserve_utf8_and_their_allocation_failure_sites() {
    let cancel = CancellationToken::default();
    let source =
        include_str!("../../../kagari-runtime/tests/fixtures/compact-kernel-string-slice.kgr");
    let product = compile("memory:///jit-slice.kgr", source, &cancel);
    let pc = opcode_pc(&product, "slice_bytes", Opcode::CallNative);
    let program = link_jit(product, &cancel);
    let slice = program
        .bind::<(u64, u64), StringRoot>("slice_bytes")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let first = actor.call_with_cancel(slice, (0, 1), &cancel).unwrap();
    assert_eq!(actor.borrow(&first).unwrap(), "a");
    // Even an empty range must start on a boundary. A high offset cannot
    // alias the one-byte literal through a narrowing conversion.
    for range in [
        (2, 2),
        (1, 2),
        (1, 5),
        (7, 1),
        (8, 9),
        (u64::MAX, 0),
        (1u64 << 32, (1u64 << 32) + 1),
    ] {
        let Err(error) = actor.call_with_cancel(slice, range, &cancel) else {
            panic!("an invalid byte range reached a shared literal");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
        assert_eq!(error.location().unwrap().word_pc(), pc);
    }
    let empty = actor.call_with_cancel(slice, (7, 7), &cancel).unwrap();
    assert_eq!(actor.borrow(&empty).unwrap(), "");
    let owned = actor.call_with_cancel(slice, (1, 7), &cancel).unwrap();
    assert_eq!(actor.borrow(&owned).unwrap(), "é🙂");
    assert_eq!(actor.borrow(&first).unwrap(), "a");
    for offset in [1, 8] {
        let part = actor.call(slice, (offset, offset)).unwrap();
        assert_eq!(actor.borrow(&part).unwrap(), "");
    }
    assert_eq!(actor.jit_entries(), 12);

    let boundary = program.bind::<(StringRoot, u64), bool>("boundary").unwrap();
    for at in [0, 1, 2, 3, 5, 6, 7, 1 << 32, u64::MAX] {
        assert_eq!(
            actor.call(boundary, (&owned, at)).unwrap(),
            matches!(at, 0 | 2 | 6)
        );
    }
    assert!(actor.call(boundary, (&empty, 0)).unwrap());
    let affixes = program
        .bind::<(StringRoot, StringRoot), bool>("affixes")
        .unwrap();
    assert!(actor.call(affixes, (&owned, &empty)).unwrap());
    assert!(!actor.call(affixes, (&empty, &owned)).unwrap());
    assert!(actor.call(affixes, (&owned, &owned)).unwrap());
    assert_eq!(actor.jit_entries(), 25);

    let mut bounded = program.runtime(RuntimeLimits {
        max_heap_bytes: 0,
        ..Default::default()
    });
    for (range, expected) in [((0, 1), "a"), ((7, 8), "z"), ((1, 1), ""), ((8, 8), "")] {
        let part = bounded.call_with_cancel(slice, range, &cancel).unwrap();
        assert_eq!(bounded.borrow(&part).unwrap(), expected);
    }
    for (range, kind) in [
        ((2, 2), RuntimeErrorKind::IndexOutOfBounds),
        ((1, 2), RuntimeErrorKind::IndexOutOfBounds),
        ((1, 3), RuntimeErrorKind::ResourceLimitExceeded),
    ] {
        let Err(error) = bounded.call_with_cancel(slice, range, &cancel) else {
            panic!("unexpected shared literal for {range:?}");
        };
        assert_eq!(error.kind(), kind);
        assert_eq!(error.location().unwrap().word_pc(), pc);
    }
    assert_eq!(bounded.jit_entries(), 7);

    let compare = program
        .bind::<(StringRoot, StringRoot), i32>("compare_texts")
        .unwrap();
    // The first batch ends inside the two differing UTF-8 scalars.
    let prefix = "a".repeat(TEXT_BATCH_BYTES - 1);
    let low = actor
        .root_string_with_cancel(&format!("{prefix}é"), &cancel)
        .unwrap();
    let high = actor
        .root_string_with_cancel(&format!("{prefix}ê"), &cancel)
        .unwrap();
    let embedded = actor.root_string_with_cancel("a\0", &cancel).unwrap();
    let before = actor.jit_entries();
    for (args, expected) in [
        ((&empty, &first), 13),
        ((&embedded, &first), 31),
        ((&first, &owned), 13),
        ((&owned, &first), 31),
        ((&first, &first), 22),
        ((&low, &high), 13),
    ] {
        assert_eq!(
            actor.call_with_cancel(compare, args, &cancel).unwrap(),
            expected
        );
    }
    assert_eq!(actor.jit_entries() - before, 6);

    // Two rooted eight-byte inputs fill the heap. Both cmp and
    // partial_cmp must still succeed with immediate results.
    let mut tight = program.runtime(RuntimeLimits {
        max_heap_bytes: 32,
        ..Default::default()
    });
    let a = tight.root_string_with_cancel("01234567", &cancel).unwrap();
    assert_eq!(
        tight.call_with_cancel(compare, (&a, &a), &cancel).unwrap(),
        22
    );
    let b = tight.root_string_with_cancel("12345678", &cancel).unwrap();
    assert_eq!(
        tight.call_with_cancel(compare, (&a, &b), &cancel).unwrap(),
        13
    );
    drop(b);
    assert_eq!(
        tight.call_with_cancel(compare, (&a, &a), &cancel).unwrap(),
        22
    );
    assert_eq!(tight.jit_entries(), 3);

    let edges = program.bind::<(u64, u64), i32>("compare_edges").unwrap();
    assert_eq!(actor.call(edges, (1, 7)).unwrap(), 13);
    assert_eq!(bounded.call(edges, (1, 7)).unwrap(), 13);
    // Use two allocating slices so the first argument must stay rooted
    // when the pending second child collects before returning.
    drop(a);
    tight.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    assert_eq!(tight.call(edges, (3, 3)).unwrap(), 13);
    assert!(tight.gc_stress_statistics().unwrap().completed >= 2);
}

#[test]
fn slice_preflight_validates_before_poll_and_charges_one_copy() {
    let cancel = CancellationToken::default();
    let source = include_str!("../fixtures/embedding/jit/slice-handoff.kgr");
    let product = compile("memory:///slice-handoff.kgr", source, &cancel);
    let pc = opcode_pc(&product, "slice_input", Opcode::CallNative);
    let program = link_jit(product, &cancel);
    let slice = program
        .bind::<(StringRoot, u64, u64), StringRoot>("slice_input")
        .unwrap();
    let text = "é0123456789abcdefghijklmnopqrst";
    let mut actor = program.runtime(RuntimeLimits::default());
    let input = actor.root_string_with_cancel(text, &cancel).unwrap();
    // Keep Mark open through all six one-position stops. Closing it
    // would freeze even the live first copy and force a legitimate
    // second page miss in the middle of a cold/hit pair.
    let anchors = (0..6)
        .map(|_| actor.root_string_with_cancel(text, &cancel).unwrap())
        .collect::<Vec<_>>();
    actor.set_gc_stress(Schedule::Every(NonZeroU64::new(2).unwrap()));
    for (start, end) in [
        (1, 4),
        (0, 1),
        (4, 2),
        (0, 1 << 32),
        (u64::MAX - 2, u64::MAX),
    ] {
        let Err(error) = actor.call(slice, (&input, start, end)) else {
            panic!("accepted invalid range {start}..{end}");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
        assert_eq!(error.location().unwrap().word_pc(), pc);
    }
    for (start, end, expected) in [(0, 0, ""), (2, 3, "0")] {
        let part = actor.call(slice, (&input, start, end)).unwrap();
        assert_eq!(actor.borrow(&part).unwrap(), expected);
    }
    assert_eq!(actor.gc_stress_statistics().unwrap().opportunities, 0);
    // Keep a survivor in each cold class across the second, selected copy.
    for end in [2, 6, 9, 13, 17, 21] {
        let first = actor.call(slice, (&input, 0, end)).unwrap();
        let next = actor.call(slice, (&input, 0, end)).unwrap();
        for part in [first, next] {
            assert_eq!(actor.borrow(&part).unwrap(), &text[..end as usize]);
        }
    }
    // Same warm class without a collection request, including a nonzero
    // start and an interior end. This hit must not consume a second ordinal.
    let ready = actor.call(slice, (&input, 2, 24)).unwrap();
    assert_eq!(actor.borrow(&ready).unwrap(), &text[2..24]);
    let stats = actor.gc_stress_statistics().unwrap();
    assert_eq!((stats.opportunities, stats.completed), (13, 6));
    assert_eq!(
        (stats.hits, stats.post_trace_hits, stats.fallback),
        (7, 6, 6)
    );
    assert_eq!((stats.uncovered, stats.page_misses), (0, 6));
    for anchor in anchors {
        assert_eq!(actor.borrow(&anchor).unwrap(), text);
    }

    // A 32-byte rooted input occupies 48 bytes. A Native 25-byte slice
    // needs a separate 36-byte block even when the input page has space.
    for max_heap_bytes in [83, 84] {
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes,
            ..Default::default()
        });
        let input = actor.root_string_with_cancel(text, &cancel).unwrap();
        actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
        let result = actor.call(slice, (&input, 0, 25));
        if max_heap_bytes == 83 {
            let Err(error) = result else {
                panic!("a 36-byte slice exceeded the available 35 bytes");
            };
            assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
            assert_eq!(error.location().unwrap().word_pc(), pc);
        } else {
            assert_eq!(actor.borrow(&result.unwrap()).unwrap(), &text[..25]);
        }
        assert_eq!(actor.gc_stress_statistics().unwrap().opportunities, 1);
    }
}

#[test]
fn last_use_string_survives_slice_admission_but_not_the_next_allocation() {
    let cancel = CancellationToken::default();
    let source = include_str!("../fixtures/embedding/jit/slice-handoff.kgr");
    let product = compile("memory:///slice-handoff.kgr", source, &cancel);
    let admission = opcode_pc(&product, "trim_edges", Opcode::CallNative);
    let reference = VerifiedCompactProgram::new(product.program().clone(), &cancel).unwrap();
    let vm = core_engine(&cancel)
        .unwrap()
        .link(reference, &cancel)
        .unwrap();
    for (program, jit) in [(vm, false), (link_jit(product, &cancel), true)] {
        let slice = program.bind::<(u64,), StringRoot>("slice_handoff").unwrap();
        // Each 6–8 byte String costs 16 bytes. The caller's expected value
        // and the child's last-use source must both survive admission of part.
        for max_heap_bytes in [47, 48] {
            let mut actor = program.runtime(RuntimeLimits {
                max_heap_bytes,
                ..Default::default()
            });
            for (start, expected) in [(0, "é🙂"), (8, "ß🙃")] {
                actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
                actor.start_backend_observation();
                let before = actor.jit_entries();
                let result = actor.call(slice, (start,));
                let counts = actor.take_backend_observation().unwrap();
                if jit {
                    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 1, 0));
                    assert_eq!(actor.jit_entries() - before, counted_entries(1, 2));
                } else {
                    assert_eq!((counts.interpreted, counts.jit, counts.aot), (2, 0, 0));
                }
                let gc = actor.gc_stress_statistics().unwrap();
                if max_heap_bytes == 47 {
                    let Err(error) = result else {
                        panic!("slice admission lost a live String");
                    };
                    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
                    let site = error.location().unwrap();
                    assert_eq!(site.function().declaration.name(), Some("trim_edges"));
                    assert_eq!(site.word_pc(), admission);
                    assert!(gc.completed >= 3, "{gc:?}");
                } else {
                    // Still inside trim_edges, only the source can make room
                    // for the fourth String. No Host root can keep it alive.
                    let result = result.unwrap();
                    assert_eq!(actor.borrow(&result).unwrap(), expected);
                    assert!(gc.completed >= 4, "{gc:?}");
                }
            }
        }
    }
}

#[test]
fn native_text_comparison_respects_nul_and_the_complete_tail() {
    let cancel = CancellationToken::default();
    let source = include_str!("../fixtures/embedding/jit/module-literals.kgr");
    let product = compile("memory:///module-literals.kgr", source, &cancel);
    assert!(
        instructions(&product, "different")
            .iter()
            .any(|op| matches!(op.opcode, Opcode::StringEq | Opcode::StringNotEq))
    );
    let program = link_jit(product, &cancel);
    let different = program
        .bind::<(StringRoot, StringRoot), bool>("different")
        .unwrap();
    let [starts, ends] = ["prefix", "suffix"].map(|name| {
        program
            .bind::<(StringRoot, StringRoot), bool>(name)
            .unwrap()
    });
    let mut actor = program.runtime(RuntimeLimits::default());
    let prefix = "x".repeat(TEXT_BATCH_BYTES);
    let left_tail = format!("{prefix}a");
    let right_tail = format!("{prefix}b");
    let inputs = [
        ("", ""),
        ("", "\0"),
        ("\0", "\0"),
        ("b", "a"),
        ("a\0b", "a\0c"),
        ("é", "é"),
        // Word boundaries, overlapping tails and an unaligned suffix.
        ("1234567", "1234567"),
        ("12345678", "12345678"),
        ("123456789", "12345678x"),
        ("123456789", "x23456789"),
        // The same difference after NUL must survive both overlapping loads.
        ("a\0cdefghi", "a\0cdxfghi"),
        ("é1234567!", "é1234567"),
        ("!é1234567", "é1234567"),
        ("1234567890123456", "12345678x0123456"),
        ("12345678901234567", "12345678x01234567"),
        (prefix.as_str(), prefix.as_str()),
        (left_tail.as_str(), left_tail.as_str()),
        (left_tail.as_str(), right_tail.as_str()),
    ];
    for (a, b) in inputs {
        let left = actor.root_string_with_cancel(a, &cancel).unwrap();
        let right = actor.root_string_with_cancel(b, &cancel).unwrap();
        for (op, expected) in [
            (different, a != b),
            (starts, a.starts_with(b)),
            (ends, a.ends_with(b)),
        ] {
            assert_eq!(actor.call(op, (&left, &right)).unwrap(), expected);
        }
    }
    // The same handle can decide inequality before even a multi-batch scan.
    let shared = actor.root_string_with_cancel(&left_tail, &cancel).unwrap();
    assert!(!actor.call(different, (&shared, &shared)).unwrap());
    assert_eq!(actor.jit_entries(), 3 * inputs.len() as u64 + 1);
}
