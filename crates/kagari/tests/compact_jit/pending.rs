//! Root handoff and cleanup across private JIT frames and VM transitions.
use super::{
    MIXED, MIXED_URI, compile, core_engine, counted_entries, function_ref, instructions, link_jit,
    mixed_engine, opcode_pc,
};
use crate::{edit::editor, release_lowering};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::jit,
    program::CompactFunction,
    verify::VerifiedCompactProgram,
    wire,
    word::{Opcode, Operands, encode},
};
use kagari_exec::{jit::JitInstruction, roots::Point};
use kagari_runtime::{
    compact::{ArrayRoot, ExecutionError, RuntimeLimits, gc_stress::Schedule},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use std::num::NonZeroU64;

// Reuse the last-use child's local for its enclosing variant. Only the
// deferred argument carries the child across the second allocation.
fn aliased_preflight(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let product = compile(
        "memory:///preflight.kgr",
        include_str!("../fixtures/embedding/jit/preflight.kgr"),
        cancel,
    );
    let id = function_ref(&product, "nested");
    let code = product.instructions(id).unwrap();
    let home = code
        .iter()
        .find_map(|op| match (op.opcode, op.operands) {
            (Opcode::MoveToOutRef, Operands::Ab { b, .. }) => Some(b),
            _ => None,
        })
        .unwrap();
    let mut draft = product.program().clone();
    let words = &mut draft.functions[id.index()].words;
    for mut op in code.iter().copied() {
        match (op.opcode, &mut op.operands) {
            (
                Opcode::MakeEnum,
                Operands::Construct {
                    variant: Some(1),
                    dst,
                    ..
                },
            ) => *dst = home,
            (Opcode::ArrayRepeatRef, Operands::Abc { b, .. }) => *b = home,
            _ => continue,
        }
        let encoded = encode(op.opcode, op.operands).unwrap();
        words[op.start_pc..op.next_pc].copy_from_slice(encoded.as_words());
    }
    let product = VerifiedCompactProgram::new(draft, cancel).unwrap();
    let body = jit::project(&product, id, cancel).unwrap();
    let site = body
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .find_map(|op| match op {
            JitInstruction::Construct(site) if site.args.roots == 1 => Some(site),
            _ => None,
        })
        .unwrap();
    let [child] = site.args.deferred_roots(&body.ssa.operands) else {
        panic!("expected a sole deferred child")
    };
    assert_ne!(*child, site.dst);
    assert_eq!(
        body.ssa.homes[*child as usize],
        body.ssa.homes[site.dst as usize]
    );
    product
}

const SCALAR_REPEAT: &str = include_str!("../fixtures/embedding/jit/scalar-repeat.kgr");

#[test]
fn scalar_repeat_preserves_every_kind_across_traced_and_unselected_claims() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///scalar-repeat.kgr", SCALAR_REPEAT, &cancel);
    let program = link_jit(product, &cancel);
    let mut actor = program.runtime(RuntimeLimits::default());
    let every = Schedule::Every(NonZeroU64::MIN);
    let alternate = Schedule::Every(NonZeroU64::new(2).unwrap());
    let ints = program
        .bind::<(i32, u64), ArrayRoot<i32>>("repeat_i32")
        .unwrap();
    // Keep Mark open: closing a Major would freeze even a live warm page.
    let anchors = (0..48)
        .map(|_| actor.call(ints, (11, 1)).unwrap())
        .collect::<Vec<_>>();
    for count in 0..=17 {
        // Keep a live array of this class across the trace. The new claim
        // must be fresh, not an alias of the retained warmup allocation.
        let held = actor.call(ints, (19, count)).unwrap();
        actor.set_gc_stress(alternate);
        for seed in [-23, i32::MIN] {
            let result = actor.call(ints, (seed, count)).unwrap();
            assert_eq!(actor.borrow(&result).unwrap(), vec![seed; count as usize]);
            assert_eq!(actor.borrow(&held).unwrap(), vec![19; count as usize]);
        }
        let stats = actor.gc_stress_statistics().unwrap();
        assert_eq!((stats.opportunities, stats.completed), (2, 1));
        assert_eq!(
            (
                stats.hits,
                stats.post_trace_hits,
                stats.fallback,
                stats.uncovered
            ),
            (2, 1, 0, 0),
            "{count}: {stats:?}"
        );
    }

    // Each scalar uses the element layout, not its widened register carrier.
    macro_rules! check {
        ($ty:ty, $seed:expr) => {{
            let make = program
                .bind::<($ty, u64), ArrayRoot<$ty>>(concat!("repeat_", stringify!($ty)))
                .unwrap();
            let seed: $ty = $seed;
            let held = actor.call(make, (seed, 17)).unwrap();
            actor.set_gc_stress(every);
            let result = actor.call(make, (seed, 17)).unwrap();
            for array in [&held, &result] {
                let data = actor.borrow(array).unwrap();
                assert_eq!(data.len(), 17);
                assert!(
                    data.iter()
                        .all(|value| value.to_ne_bytes() == seed.to_ne_bytes())
                );
            }
            let stats = actor.gc_stress_statistics().unwrap();
            assert_eq!(
                (stats.opportunities, stats.post_trace_hits),
                (1, 1),
                "{stats:?}"
            );
        }};
    }
    check!(i8, i8::MIN);
    check!(i16, -12345);
    check!(i64, i64::MIN);
    check!(u8, u8::MAX);
    check!(u16, u16::MAX);
    check!(u32, u32::MAX);
    check!(u64, u64::MAX);
    check!(f32, f32::from_bits(0xffc1_2345));
    check!(f64, -0.0);

    let flag = program.bind::<(bool, u64), bool>("last_bool").unwrap();
    let letter = program.bind::<(char, u64), char>("last_char").unwrap();
    let units = program.bind::<(u64,), u64>("units").unwrap();
    actor.set_gc_stress(every);
    for _ in 0..2 {
        assert!(actor.call(flag, (true, 16)).unwrap());
        assert_eq!(actor.call(letter, ('🦀', 15)).unwrap(), '🦀');
        assert_eq!(
            actor.call(units, (u64::from(u32::MAX),)).unwrap(),
            u64::from(u32::MAX)
        );
    }
    let stats = actor.gc_stress_statistics().unwrap();
    assert_eq!((stats.opportunities, stats.completed), (6, 6));
    assert_eq!(stats.hits + stats.fallback, 6);
    assert!(stats.post_trace_hits >= 3, "{stats:?}");

    for anchor in anchors {
        assert_eq!(actor.borrow(&anchor).unwrap(), &[11]);
    }
}

#[test]
fn scalar_repeat_misses_complete_once_and_length_faults_precede_polling() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///scalar-repeat.kgr", SCALAR_REPEAT, &cancel);
    let pc = opcode_pc(&product, "repeat_i32", Opcode::ArrayRepeatScalar);
    let program = link_jit(product, &cancel);
    let ints = program
        .bind::<(i32, u64), ArrayRoot<i32>>("repeat_i32")
        .unwrap();
    for interval in [1, 3] {
        let mut cold = program.runtime(RuntimeLimits::default());
        cold.set_gc_stress(Schedule::Every(NonZeroU64::new(interval).unwrap()));
        for count in [16, 1024] {
            let result = cold.call(ints, (-9, count)).unwrap();
            assert_eq!(cold.borrow(&result).unwrap(), vec![-9; count as usize]);
        }
        let stats = cold.gc_stress_statistics().unwrap();
        assert_eq!((stats.page_misses, stats.fallback), (1, 2));
        assert_eq!(
            (stats.opportunities, stats.completed, stats.uncovered),
            (2, 2 / interval, 0)
        );
        for count in [(1u64 << 32) + 16, u64::MAX] {
            let Err(error) = cold.call(ints, (-1, count)) else {
                panic!("wide count was truncated: {count}");
            };
            assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
            assert_eq!(error.location().unwrap().word_pc(), pc);
        }
        let stats = cold.gc_stress_statistics().unwrap();
        assert_eq!(
            (stats.opportunities, stats.completed, stats.uncovered),
            (2, 2 / interval, 2)
        );
    }
}

#[test]
fn queens_repeats_keep_one_opportunity_per_array_in_private_calls() {
    let cancel = CancellationToken::default();
    let source = concat!(
        "use core::cmp::PartialOrd;
",
        include_str!("../../../../benchmarks/suites/awfy/micro/queens.kgr"),
    );
    let product = compile("memory:///queens.kgr", source, &cancel);
    let program = link_jit(product, &cancel);
    let run = program.bind::<(i32,), i32>("run").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    assert_eq!(actor.call(run, (1,)).unwrap(), 1);
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    assert_eq!(actor.call(run, (1,)).unwrap(), 1);
    let stats = actor.gc_stress_statistics().unwrap();
    // Four empty arrays and one Queens, then ten rounds of four repeats.
    assert_eq!((stats.opportunities, stats.completed), (45, 45));
    assert!(stats.hits + stats.fallback >= 40, "{stats:?}");
    assert!(stats.post_trace_hits > 0, "{stats:?}");
    assert_eq!(stats.uncovered, 0);
}

#[test]
fn preflight_completes_a_cold_wide_literal_from_its_scalar_window() {
    let cancel = CancellationToken::default();
    let product = aliased_preflight(&cancel);
    opcode_pc(&product, "wide", Opcode::MakeArrayRef);
    let program = link_jit(product, &cancel);
    let wide = program.bind::<(u64, u64), u64>("wide").unwrap();
    for (index, expected) in [(0, u64::MAX), (1, 0)] {
        let mut actor = program.runtime(RuntimeLimits::default());
        actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
        assert_eq!(actor.call(wide, (u64::MAX, index)).unwrap(), expected);
        let stats = actor.gc_stress_statistics().unwrap();
        assert_eq!((stats.opportunities, stats.completed), (1, 1));
        assert_eq!(
            (stats.page_misses, stats.fallback, stats.uncovered),
            (1, 1, 0)
        );
    }
}

#[test]
fn preflight_counts_a_cold_miss_once_and_preserves_a_deferred_child() {
    let cancel = CancellationToken::default();
    let product = aliased_preflight(&cancel);
    let repeat_pc = opcode_pc(&product, "nested", Opcode::ArrayRepeatRef);
    let program = link_jit(product, &cancel);
    let save = program.bind::<(i32, u64), ()>("save").unwrap();
    let size = program.bind::<(), u64>("size").unwrap();
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    let mut inactive = program.runtime(RuntimeLimits::default());
    let mut active = program.runtime(RuntimeLimits::default());
    assert_eq!(inactive.call(size, ()).unwrap(), 0);
    inactive.call(save, (24, 3)).unwrap();
    // Initialize only the empty 16-byte static. The 32-byte class is
    // cold on this actor even though the sibling already used it.
    assert_eq!(active.call(size, ()).unwrap(), 0);
    active.set_gc_stress(Schedule::Every(NonZeroU64::new(2).unwrap()));
    active.start_backend_observation();
    active.call(save, (1, 3)).unwrap();
    let seen = active.take_backend_observation().unwrap();
    assert_eq!((seen.interpreted, seen.jit, seen.aot), (0, 1, 0));
    let first = active.gc_stress_statistics().unwrap();
    assert_eq!(
        (first.opportunities, first.requested, first.completed),
        (3, 1, 1)
    );
    assert_eq!(
        (first.deferred, first.uncovered, first.over_limit),
        (0, 0, 0)
    );
    assert!(first.page_misses >= 1);
    assert_eq!(first.hits + first.fallback, 3);
    assert_eq!(active.call(inspect, ()).unwrap(), 19);
    assert_eq!(inactive.call(inspect, ()).unwrap(), 42);
    assert!(inactive.gc_stress_statistics().is_none());

    // Install and reset after warmup. Vary both the seed and nonconstant
    // repeat count and keep the static as the sole surviving root.
    for interval in [1, 2] {
        active.set_gc_stress(Schedule::Every(NonZeroU64::new(interval).unwrap()));
        assert_eq!(active.gc_stress_statistics().unwrap(), Default::default());
        for i in 0..16 {
            let count = 2 + (i % 2) as u64;
            active.call(save, (i, count)).unwrap();
            assert_eq!(active.call(size, ()).unwrap(), count);
            assert_eq!(active.call(inspect, ()).unwrap(), i + 18);
        }
        let stats = active.gc_stress_statistics().unwrap();
        assert_eq!(stats.opportunities, 48);
        assert_eq!(stats.hits + stats.fallback, 48);
        assert_eq!(
            (stats.deferred, stats.uncovered, stats.over_limit),
            (0, 0, 0)
        );
        assert_eq!(stats.requested, 48 / interval);
        assert_eq!(stats.requested, stats.completed);
        assert!(stats.post_trace_hits > 0);
        if interval == 2 {
            assert!(stats.hits > stats.post_trace_hits);
        } else {
            assert_eq!(stats.hits, stats.post_trace_hits);
        }
    }

    // The length fault precedes its poll, and cannot overwrite SERIES.
    active.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    let error = active.call(save, (0, u64::MAX)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.location().unwrap().word_pc(), repeat_pc);
    let failed = active.gc_stress_statistics().unwrap();
    assert_eq!(
        (failed.opportunities, failed.completed, failed.uncovered),
        (2, 2, 1)
    );
    assert_eq!(active.call(inspect, ()).unwrap(), 33);
}

#[test]
fn preflight_quota_failure_at_the_alias_preserves_the_cold_miss_ordinal() {
    let cancel = CancellationToken::default();
    let product = aliased_preflight(&cancel);
    let parent_pc = instructions(&product, "nested")
        .iter()
        .rfind(|op| op.opcode == Opcode::MakeEnum)
        .unwrap()
        .start_pc;
    let repeat_pc = opcode_pc(&product, "nested", Opcode::ArrayRepeatRef);
    let program = link_jit(product, &cancel);
    let save = program.bind::<(i32, u64), ()>("save").unwrap();
    let size = program.bind::<(), u64>("size").unwrap();
    let inspect = program.bind::<(), i32>("inspect").unwrap();
    // Empty static, two boxed variants and a three-element array cost
    // 16 + 32 + 32 + 32. Each deficit requires a fresh trace.
    for (limit, stop, polls) in [
        (79, Some(parent_pc), 2),
        (111, Some(repeat_pc), 3),
        (112, None, 3),
    ] {
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: limit,
            ..Default::default()
        });
        assert_eq!(actor.call(size, ()).unwrap(), 0);
        actor.set_gc_stress(Schedule::Every(NonZeroU64::new(2).unwrap()));
        let result = actor.call(save, (24, 3));
        let stats = actor.gc_stress_statistics().unwrap();
        assert_eq!(
            (stats.opportunities, stats.requested, stats.completed),
            (polls, 1, 1)
        );
        assert_eq!((stats.deferred, stats.uncovered), (0, 0));
        assert_eq!(stats.over_limit, u64::from(stop.is_some()));
        if let Some(pc) = stop {
            let error = result.unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
            assert_eq!(error.location().unwrap().word_pc(), pc);
            assert_eq!(actor.call(size, ()).unwrap(), 0);
            if pc == parent_pc {
                assert_eq!((stats.hits, stats.fallback, stats.page_misses), (0, 1, 1));
            }
        } else {
            result.unwrap();
            assert_eq!(actor.call(inspect, ()).unwrap(), 42);
        }
    }
}

#[test]
fn collecting_recursion_keeps_one_distinct_array_per_suspended_caller() {
    let cancel = CancellationToken::default();
    let product = compile(
        "memory:///recursive-roots.kgr",
        include_str!("../fixtures/embedding/jit/recursive-roots.kgr"),
        &cancel,
    );
    let reference = VerifiedCompactProgram::new(product.program().clone(), &cancel).unwrap();
    let vm = core_engine(&cancel)
        .unwrap()
        .link(reference, &cancel)
        .unwrap();
    for (program, jit) in [(vm, false), (link_jit(product, &cancel), true)] {
        let descend = program.bind::<(i32,), i32>("descend").unwrap();
        let mut actor = program.runtime(RuntimeLimits::default());
        for depth in [32, 3] {
            actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
            actor.start_backend_observation();
            let before = actor.jit_entries();
            assert_eq!(actor.call(descend, (depth,)).unwrap(), (depth + 1).pow(2));
            let counts = actor.take_backend_observation().unwrap();
            let visits = depth as u64 + 1;
            if jit {
                assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 1, 0));
                assert_eq!(actor.jit_entries() - before, counted_entries(1, visits));
            } else {
                assert_eq!((counts.interpreted, counts.jit, counts.aot), (visits, 0, 0));
            }
            assert!(actor.gc_stress_statistics().unwrap().completed >= visits);
        }
    }
}

#[test]
fn array_bulk_operations_keep_partial_construction_private_across_collection() {
    let cancel = CancellationToken::default();
    let source = include_str!("../fixtures/embedding/jit/array-bulk.kgr");
    let product = compile("memory:///array-bulk.kgr", source, &cancel);
    let bytes = wire::encode(product.program(), &cancel).unwrap();
    let decoded = wire::decode(&bytes, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(decoded, &cancel).unwrap();
    let vm = core_engine(&cancel)
        .unwrap()
        .link(verified, &cancel)
        .unwrap();
    for (program, jit) in [(vm, false), (link_jit(product, &cancel), true)] {
        let build = program.bind::<(), i32>("build").unwrap();
        let staged = program.bind::<(u64,), u64>("staged").unwrap();
        let make = program.bind::<(), ArrayRoot<i32>>("make").unwrap();
        let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
        let fail = program.bind::<(ArrayRoot<i32>, i32), ()>("fail").unwrap();
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 32 * 1024,
            ..RuntimeLimits::default()
        });
        // The first singleton opens a size class, the second can reuse it.
        let singleton = program.bind::<(), i32>("singleton").unwrap();
        for _ in 0..2 {
            assert_eq!(actor.call_with_cancel(singleton, (), &cancel).unwrap(), 1);
        }
        // Force a length fault, a small repeat and a large fallback
        // while the first argument of inspect is live.
        let err = actor
            .call_with_cancel(staged, (u64::MAX,), &cancel)
            .unwrap_err();
        assert_eq!(err.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        for count in [3, 1025] {
            assert_eq!(
                actor.call_with_cancel(staged, (count,), &cancel).unwrap(),
                16
            );
        }
        let values = actor.call_with_cancel(make, (), &cancel).unwrap();
        for (mode, expected) in [(0, 123), (1, 123), (2, 523)] {
            let err = actor
                .call_with_cancel(fail, (&values, mode), &cancel)
                .unwrap_err();
            assert_eq!(err.kind(), RuntimeErrorKind::IndexOutOfBounds);
            assert_eq!(
                actor.call_with_cancel(read, (&values,), &cancel).unwrap(),
                expected
            );
        }
        actor.start_backend_observation();
        assert_eq!(actor.call_with_cancel(build, (), &cancel).unwrap(), 42);
        let frames = actor.take_backend_observation().unwrap();
        assert_eq!(frames.jit > 0, jit);
        assert_eq!(frames.interpreted > 0, !jit);
        assert_eq!(actor.call_with_cancel(build, (), &cancel).unwrap(), 42);
    }
}

#[test]
fn private_callers_preserve_temporaries_across_collection() {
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
        max_heap_bytes: 32 * 1024,
        ..RuntimeLimits::default()
    });
    let spare = actor.call_with_cancel(make, (10,), &cancel).unwrap();
    let before = actor.jit_entries();
    actor.start_backend_observation();
    let first = actor
        .call_with_cancel(handoff, (&spare, 5), &cancel)
        .unwrap();
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 1, 0));
    // Both make calls, retain and consume stay private even on first use.
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 5));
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
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 5));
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
        let site = error.location().unwrap();
        assert_eq!(site.function().declaration.name(), Some("consume"));
        assert_eq!(site.word_pc(), array_pc);
        assert_eq!(tight.call_with_cancel(read, (&held,), &cancel).unwrap(), 9);
    }
}

#[test]
fn a_returning_constructor_preserves_the_outer_write_on_both_routes() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let site = opcode_pc(&product, "save", Opcode::MakeStruct);
    opcode_pc(&product, "divide_saved", Opcode::ArrayRepeatRef);
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let run = program
        .bind::<(ArrayRoot<i32>, i32), i32>("use_saved")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let items = actor.call(make, (19,)).unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(run, (&items, 2)).unwrap(), 10);
    actor.set_public_jit_entries(false);
    assert_eq!(actor.take_backend_observation().unwrap().jit, 4);

    // Saving into history requires a real object. Division can fail after
    // allocation, so divide_saved must keep its own continuation.
    let before = actor.jit_entries();
    assert_eq!(actor.call(run, (&items, 3)).unwrap(), 7);
    assert_eq!(actor.jit_entries() - before, counted_entries(1, 4));
    assert_eq!(actor.call(read, (&items,)).unwrap(), 21);

    // The held array uses 16 bytes. Saved needs another 32-byte slot.
    let mut tight = program.runtime(RuntimeLimits {
        max_heap_bytes: 47,
        ..RuntimeLimits::default()
    });
    let held = tight.call(make, (5,)).unwrap();
    for expected in [6, 7] {
        let error = tight.call(run, (&held, 2)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some("save"));
        assert_eq!(at.word_pc(), site);
        assert_eq!(tight.call(read, (&held,)).unwrap(), expected);
    }
}

fn stage_word_before(body: &mut CompactFunction, first: usize, last: usize) {
    body.words[first..=last].rotate_right(1);
    for origin in &mut body.debug.origins {
        if (first..last).contains(&(origin.pc as usize)) {
            origin.pc += 1;
        } else if origin.pc as usize == last {
            origin.pc = first as u32;
        }
    }
    body.debug.origins.sort_unstable_by_key(|o| o.pc);
}

#[test]
fn scalar_repeat_traces_the_only_staged_root_on_hit_and_polled_miss() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///scalar-repeat.kgr", SCALAR_REPEAT, &cancel);
    let name = "repeat_with_spare";
    let id = function_ref(&product, name);
    let effect = opcode_pc(&product, name, Opcode::ArrayRepeatScalar);
    let spare = instructions(&product, name)
        .iter()
        .rfind(|op| op.opcode == Opcode::MoveToOutRef)
        .unwrap();
    assert!(effect < spare.start_pc);
    assert_eq!(spare.start_pc + 1, spare.next_pc);
    let mut draft = product.program().clone();
    stage_word_before(&mut draft.functions[id.index()], effect, spare.start_pc);
    let product = VerifiedCompactProgram::new(draft, &cancel).unwrap();

    // No host or caller alias: the script creates spare here, and its
    // local dies when the second argument moves into the outgoing bank.
    let pc = opcode_pc(&product, name, Opcode::ArrayRepeatScalar);
    let body = jit::project(&product, id, &cancel).unwrap();
    let roots = &body.ssa.local_roots.as_ref().unwrap().map;
    assert!(roots.masks(Point::before(pc as u32)).all(|mask| mask == 0));
    let mut ops = body
        .blocks
        .iter()
        .flat_map(|block| &block.instructions)
        .filter(|op| {
            matches!(
                op,
                JitInstruction::StageRoot { .. } | JitInstruction::ArrayRepeat { .. }
            )
        });
    assert!(matches!(ops.next(), Some(JitInstruction::StageRoot { .. })));
    assert!(matches!(ops.next(), Some(JitInstruction::ArrayRepeat { pc: at, .. }) if *at == pc));

    let program = link_jit(product, &cancel);
    let call = program
        .bind::<(i32, i32, u64), i32>("staged_scalar")
        .unwrap();
    for (count, hits, fallback) in [(1, 1, 0), (2048, 0, 1)] {
        let mut actor = program.runtime(RuntimeLimits::default());
        // Keep Mark open so the small page opened by the literal isn't
        // frozen. These unrelated roots cannot reach either array.
        let _anchors = (0..6)
            .map(|_| {
                actor
                    .root_string_with_cancel("mark anchor", &cancel)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        // Only the repeat is selected, after spare has been staged.
        actor.set_gc_stress(Schedule::Every(NonZeroU64::new(2).unwrap()));
        let before = actor.jit_entries();
        assert_eq!(actor.call(call, (37, -19, count)).unwrap(), 56);
        assert_eq!(actor.jit_entries() - before, counted_entries(1, 3));
        let stats = actor.gc_stress_statistics().unwrap();
        assert_eq!(stats.opportunities, 2, "{stats:?}");
        assert_eq!((stats.requested, stats.completed, stats.minors), (1, 1, 1));
        assert_eq!(
            (stats.deferred, stats.uncovered, stats.page_misses),
            (0, 0, 0)
        );
        assert_eq!(
            (stats.post_trace_hits, stats.fallback),
            (hits, fallback),
            "{stats:?}"
        );
    }
}

#[test]
fn private_root_and_scalar_arguments_survive_a_collecting_effect() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    // Compact permits interleaving argument moves with non-consuming
    // effects. The source producer usually writes the argument list together.
    let name = "repeat_then_call";
    let child = function_ref(&product, name);
    let effect = opcode_pc(&product, name, Opcode::ArrayRepeatScalar);
    // Stage the second argument of each bank first. Both are parameters,
    // unlike the first reference, which the repeat has yet to allocate.
    let [spare, bump] = [Opcode::MoveToOutRef, Opcode::MoveToOutScalar].map(|opcode| {
        let arg = instructions(&product, name)
            .iter()
            .rfind(|x| x.opcode == opcode)
            .unwrap();
        assert_eq!(arg.start_pc + 1, arg.next_pc);
        arg.start_pc
    });
    assert!(effect < spare && spare < bump);
    let code = instructions(&product, name).to_vec();
    let mut draft = product.into_parts().program;
    let body = &mut draft.functions[child.index()];
    // The widened output window must keep the staged argument live without
    // treating unused slots as roots.
    body.max_out_refs = 41;
    // Move the scalar window above the local inputs to the collecting
    // effect. Its second value must survive without occupying a root.
    body.max_out_scalars += 39;
    for mut op in code {
        match (op.opcode, &mut op.operands) {
            (Opcode::MoveToOutScalar, Operands::Ab { a, .. }) => *a += 39,
            (Opcode::CallDirect, Operands::CallDirect { scalar_base, .. }) => *scalar_base += 39,
            _ => continue,
        }
        let moved = encode(op.opcode, op.operands).unwrap();
        body.words[op.start_pc..op.next_pc].copy_from_slice(moved.as_words());
    }
    stage_word_before(body, effect, spare);
    stage_word_before(body, effect + 1, bump);
    let product = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    let program = link_jit(product, &cancel);
    let make = program.bind::<(i32,), ArrayRoot<i32>>("make").unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let call = program
        .bind::<(ArrayRoot<i32>, i32, u64), ArrayRoot<i32>>("staged_repeat")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 16 * 1024,
        ..RuntimeLimits::default()
    });
    let spare = actor.call_with_cancel(make, (2,), &cancel).unwrap();
    for (i, bump) in [3, -51, 29, 107].into_iter().enumerate() {
        if i == 2 {
            actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
        }
        let before = actor.jit_entries();
        let result = actor
            .call_with_cancel(call, (&spare, bump, 2048), &cancel)
            .unwrap();
        // The widened private frame needs no VM bank growth on first use.
        assert_eq!(
            actor.jit_entries() - before,
            counted_entries(1, 3),
            "iteration {i}"
        );
        assert_eq!(
            actor.call_with_cancel(read, (&result,), &cancel).unwrap(),
            bump
        );
        assert_eq!(
            actor.call_with_cancel(read, (&spare,), &cancel).unwrap(),
            2 + 20 * (i as i32 + 1)
        );
    }
    // The large repeat misses after each rooted poll. Completion must keep
    // both staged arguments without scheduling another opportunity.
    let stats = actor.gc_stress_statistics().unwrap();
    assert_eq!(
        (stats.opportunities, stats.completed, stats.fallback),
        (2, 2, 2)
    );
}

#[test]
fn private_caller_releases_dead_locals_before_child_collection() {
    let cancel = CancellationToken::default();
    let original = MIXED.replace("leaf([0; count], spare, divisor, bump)", "spare");
    let program = link_jit(compile(MIXED_URI, &original, &cancel), &cancel).into_shared();
    let replace = program
        .bind::<(i32, u64), ArrayRoot<i32>>("replace_repeat")
        .unwrap();
    let read = program.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        // Only one 8 KiB payload fits. The first must die at an effect
        // in this frame, the second on the call that allocates the third.
        max_heap_bytes: 12 * 1024,
        ..RuntimeLimits::default()
    });
    // The original helper aliases spare without allocating. After
    // adoption the same caller must publish only_here and spare while
    // the replacement allocates, even on a previously expanded edge.
    let before = actor.jit_entries();
    let alias = actor.call(replace, (3, 1)).unwrap();
    assert_eq!(actor.jit_entries() - before, 1);
    assert_eq!(actor.call(read, (&alias,)).unwrap(), 8);
    drop(alias);
    let product = compile(MIXED_URI, MIXED, &cancel);
    let pc = opcode_pc(&product, "replace_repeat", Opcode::ArrayRepeatScalar);
    let session = SourceSession::core(None, &cancel).unwrap();
    let first = session
        .compile_source(SourceFile::new(MIXED_URI, &original))
        .unwrap();
    editor(&first, &release_lowering(&cancel))(&program, MIXED);
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    let warm = actor.call(replace, (3, 1)).unwrap();
    actor.set_public_jit_entries(false);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 3, 0));
    assert_eq!(actor.call(read, (&warm,)).unwrap(), 29);
    drop(warm);

    // The caller needs only_here and spare after return. Its old array
    // has already supplied its last scalar argument at the handoff.
    actor.set_public_jit_entries(true);
    let before = actor.jit_entries();
    let held = actor.call(replace, (7, 2048)).unwrap();
    assert_eq!(actor.jit_entries() - before, 3);
    assert_eq!(actor.call(read, (&held,)).unwrap(), 37);
    drop(held);

    // The unchanged outer body must call the replacement. Its new
    // projection can expand the unchanged leaf across the patch boundary.
    actor.set_public_jit_entries(false);
    actor.start_backend_observation();
    let before = actor.jit_entries();
    let held = actor.call(replace, (7, 2048)).unwrap();
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!((counts.interpreted, counts.jit, counts.aot), (0, 2, 0));
    assert_eq!(actor.jit_entries() - before, 2);
    assert_eq!(actor.call(read, (&held,)).unwrap(), 37);

    let Err(error) = actor.call(replace, (9, 2048)) else {
        panic!("externally rooted array must still occupy the heap")
    };
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("replace_repeat"));
    assert_eq!(at.word_pc(), pc);
    assert_eq!(actor.call(read, (&held,)).unwrap(), 37);
    drop(held);
    let next = actor.call(replace, (9, 2048)).unwrap();
    assert_eq!(actor.call(read, (&next,)).unwrap(), 41);

    // The same tight collection must also work on a fresh projection
    // where the leaf expands inside the allocating caller.
    let initial = link_jit(product, &cancel);
    let mut fresh = initial.runtime(RuntimeLimits {
        max_heap_bytes: 12 * 1024,
        ..RuntimeLimits::default()
    });
    let replace = initial
        .bind::<(i32, u64), ArrayRoot<i32>>("replace_repeat")
        .unwrap();
    let read = initial.bind::<(ArrayRoot<i32>,), i32>("read").unwrap();
    drop(fresh.call(replace, (3, 1)).unwrap());
    let before = fresh.jit_entries();
    let held = fresh.call(replace, (7, 2048)).unwrap();
    assert_eq!(fresh.jit_entries() - before, counted_entries(1, 2));
    assert_eq!(fresh.call(read, (&held,)).unwrap(), 37);
}

fn guard_faults(
    product: &VerifiedCompactProgram,
) -> [(i32, RuntimeErrorKind, usize, &'static str); 2] {
    let divide = opcode_pc(product, "guarded_child", Opcode::NumericBinary);
    let leave = instructions(product, "guarded_child")
        .iter()
        .rfind(|op| op.opcode == Opcode::CallNative)
        .unwrap()
        .start_pc;
    [
        (0, RuntimeErrorKind::ScriptTrap, divide, "42 / mode"),
        (
            -1,
            RuntimeErrorKind::HostCallFailure,
            leave,
            "receiver.leave()",
        ),
    ]
}

fn assert_guard_fault(error: &ExecutionError, kind: RuntimeErrorKind, pc: usize, expression: &str) {
    assert_eq!(error.kind(), kind);
    if kind == RuntimeErrorKind::HostCallFailure {
        assert_eq!(
            error.to_string(),
            "native call failed: collection access conflict"
        );
    }
    let site = error.location().unwrap();
    assert_eq!(site.function().declaration.name(), Some("guarded_child"));
    assert!(!site.tail_calls_elided());
    assert_eq!(site.word_pc(), pc);
    let source = site.source().unwrap();
    assert_eq!(source.uri(), MIXED_URI);
    let span = source.span();
    assert_eq!(&MIXED[span.start as usize..span.end as usize], expression);
}

#[test]
fn bridge_returns_to_its_private_caller_and_preserves_guard_ownership() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let faults = guard_faults(&product);
    opcode_pc(&product, "guarded_child", Opcode::ArrayRepeatScalar);
    let program = mixed_engine(core_engine(&cancel).unwrap(), &product, "guarded_child")
        .link(product, &cancel)
        .unwrap();
    let outer = program.bind::<(i32,), i32>("guard_outer").unwrap();
    let check = program.bind::<(i32,), i32>("guard_call").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 32 * 1024,
        ..Default::default()
    });
    // Warm both static owners. This path checks writability before acquiring either.
    assert_eq!(actor.call(check, (2,)).unwrap(), 17);
    for (public, entries) in [(true, 2), (false, 1)] {
        actor.set_public_jit_entries(public);
        actor.start_backend_observation();
        let before = actor.jit_entries();
        // VM returns 21 after collecting. Only the private bridge owns the
        // factor and the probe; the outer caller owns the separate bias.
        assert_eq!(actor.call(outer, (2,)).unwrap(), 142);
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!(
            (counts.interpreted, counts.jit, counts.aot),
            (1, entries, 0)
        );
        assert_eq!(actor.jit_entries() - before, counted_entries(entries, 2));
    }
    for (mode, kind, pc, expression) in faults {
        // The VM child must not be able to leave its caller's live probe.
        actor.start_backend_observation();
        let error = actor.call(outer, (mode,)).unwrap_err();
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!((counts.interpreted, counts.jit, counts.aot), (1, 1, 0));
        assert_guard_fault(&error, kind, pc, expression);
        assert_eq!(actor.call(check, (2,)).unwrap(), 17);
        assert_eq!(actor.call(outer, (2,)).unwrap(), 142);
    }
}

#[test]
fn private_guard_cleanup_distinguishes_return_trap_and_wrong_owner() {
    let cancel = CancellationToken::default();
    let product = compile(MIXED_URI, MIXED, &cancel);
    let faults = guard_faults(&product);
    let program = link_jit(product, &cancel);
    let call = program.bind::<(i32,), i32>("guard_call").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    // First reserve two scopes. Only one is explicitly closed. The private
    // child must restore the other on return before the caller checks it.
    actor.start_backend_observation();
    assert_eq!(actor.call_with_cancel(call, (2,), &cancel).unwrap(), 17);
    let seen = actor.take_backend_observation().unwrap();
    assert_eq!(seen.interpreted, 0);
    assert!(seen.jit >= 2);
    assert_eq!(actor.call_with_cancel(call, (2,), &cancel).unwrap(), 17);
    // A balanced entry scope may stay pending across the branch.
    assert_eq!(actor.call_with_cancel(call, (3,), &cancel).unwrap(), 14);
    for (mode, kind, pc, expression) in faults {
        let error = actor.call_with_cancel(call, (mode,), &cancel).unwrap_err();
        assert_guard_fault(&error, kind, pc, expression);
        // The same two static owners must already be writable on entry.
        assert_eq!(actor.call_with_cancel(call, (3,), &cancel).unwrap(), 14);
    }
}
