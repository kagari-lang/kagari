//! Cold and warm dispatch with actual actors and API stress requests.
mod projection;
use kagari::{Engine, JitMode, advanced::CancellationToken};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::{
    gc_stress::{Schedule, Statistics},
    jit::{InvocationEntry, measure_invocation},
};
use std::{num::NonZeroU64, thread::Builder};

fn exercise(control: &str, policy: &str, count: u64, bytes: &[u8]) -> [u64; 2] {
    let mut digests = Vec::new();
    let engine = if control == "vm" {
        Engine::builder()
    } else {
        Engine::builder().with_jit(JitMode::Eager)
    }
    .build()
    .unwrap();
    let (_, attachment) = CompactArtifact::from_bytes(bytes, &CancellationToken::default())
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    let program = engine.load_bytes(bytes).unwrap();
    assert!(program.overflow_checks());
    println!("MODE,{control},{policy},{count},{}", bytes.len());
    let prep = program.bind::<(u64,), u64>("prepare").unwrap();
    for (task, check) in [("fixed", "inspect_cells"), ("dynamic", "inspect_arrays")] {
        let op = program.bind::<(u64,), u64>(task).unwrap();
        let verify = program.bind::<(), u64>(check).unwrap();
        let mut actor = program.actor();
        if control == "public" {
            actor.set_public_jit_entries(true);
        }
        assert_eq!(actor.call(prep, (16,)).unwrap(), 32);
        match policy {
            "off" => (),
            "every" => actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN)),
            "spaced" => actor.set_gc_stress(Schedule::Every(NonZeroU64::new(2).unwrap())),
            "seed" => actor.set_gc_stress(Schedule::Seeded(42)),
            _ => unreachable!(),
        }
        actor.start_backend_observation();
        let mut calls = 0u64;
        let mut objs = 0usize;
        let mut bytes = 0usize;
        let mut helpers = 0usize;
        let mut commits = 0usize;
        for i in 0..count {
            let expected = if task == "fixed" { i } else { 2 + i % 2 };
            let start = actor.jit_entries();
            let value = {
                let (v, m) = measure_invocation(|| actor.call(op, (i,)).unwrap());
                let m = m.unwrap();
                let ty = if control == "vm" {
                    InvocationEntry::Interpreted
                } else {
                    InvocationEntry::Jit
                };
                assert_eq!(m.first_entry, Some(ty));
                assert_eq!(m.allocations, 1);
                objs += m.allocations;
                bytes += m.allocated_bytes;
                helpers += m.helpers;
                commits += m.collections;
                v
            };
            assert_eq!(value, expected);
            calls += actor.jit_entries() - start;
        }
        let backend = actor.take_backend_observation().unwrap();
        assert_eq!(backend.aot, 0);
        if control == "vm" {
            assert!(backend.interpreted >= count);
            assert_eq!((backend.jit, calls), (0, 0));
        } else {
            assert!(backend.jit >= count && calls >= count);
            assert_eq!(backend.interpreted, 0);
        }
        let stats = actor.gc_stress_statistics();
        assert_eq!(stats.is_none(), policy == "off");
        let Statistics {
            opportunities,
            requested,
            deferred,
            completed,
            minors,
            interleaved_minors,
            sweeping_minors,
            decisions,
            hits,
            post_trace_hits,
            page_misses,
            over_limit,
            fallback,
            uncovered,
        } = stats.unwrap_or_default();
        let sum = actor.call(verify, ()).unwrap();
        let expected = if task == "fixed" {
            (count - 16..count).sum::<u64>()
        } else {
            40
        };
        assert_eq!(sum, expected);
        assert_eq!(objs as u64, count);
        assert_eq!(bytes as u64, count * if task == "fixed" { 16 } else { 32 });
        if policy == "off" {
            assert_eq!((opportunities, requested, completed), (0, 0, 0));
        } else {
            assert_eq!(opportunities, count);
            if policy == "every" {
                assert_eq!(completed, count);
            } else if policy == "spaced" {
                assert_eq!(completed, count / 2);
            } else if count == 1024 {
                assert_eq!(completed, 240);
            }
            if control == "jit" {
                assert_eq!(hits + fallback, count);
                assert!(post_trace_hits > 0 && post_trace_hits <= completed);
                assert_eq!((uncovered, over_limit), (0, 0));
                if policy != "every" {
                    assert!(hits > post_trace_hits);
                }
            } else {
                assert_eq!(hits, 0);
            }
        }
        digests.push(decisions);
        assert_eq!(requested, completed);
        assert_eq!(deferred, 0);
        println!(
            "{task} calls={calls} objects={objs} bytes={bytes} helpers={helpers} commits={commits} opportunities={opportunities} requested={requested} completed={completed} minors={minors} interleaved={interleaved_minors} sweeping={sweeping_minors} decisions={decisions} hits={hits} traced_hits={post_trace_hits} page_miss={page_misses} over_limit={over_limit} fallback={fallback} uncovered={uncovered}"
        );
    }
    digests.try_into().unwrap()
}

fn main() {
    Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            projection::run();
            let bytes = Engine::builder()
                .build()
                .unwrap()
                .export_bytes(include_str!("h2.kgr"))
                .unwrap();
            for count in [32, 1024] {
                for policy in ["off", "every", "spaced", "seed"] {
                    let expected = exercise("vm", policy, count, &bytes);
                    for control in ["public", "jit"] {
                        assert_eq!(exercise(control, policy, count, &bytes), expected);
                    }
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
