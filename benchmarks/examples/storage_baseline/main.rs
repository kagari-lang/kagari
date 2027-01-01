//! Matched storage controls. Only stripped calls contribute warm samples.
mod host;
mod products;

use std::{env, sync::Arc, time::Instant};

use kagari::{
    JitMode,
    engine::{
        source::{self, ArtifactOptions, SourceSession},
        with_jit,
    },
};
use kagari_base::cancellation::CancellationToken;
#[cfg(not(feature = "jit-dump"))]
use kagari_base::observe::thread_cpu_ns;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::measure_invocation;
use kagari_runtime::compact::{HostSchema, Program};
use kagari_source::source::SourceFile;

const N: i32 = 1000;

fn cases(n: i32) -> Vec<(String, i32)> {
    let sum = (0..n).map(|i| i % 97).sum::<i32>();
    let mut cases = ["scalar", "fixed", "growing", "mapping"]
        .map(|name| (name.into(), sum))
        .to_vec();
    cases.push(("repeated".into(), n * 7));
    for width in products::WIDTHS {
        let w = width as i32;
        cases.push((format!("product{width}"), sum * w + n * w * (w - 1) / 2));
    }
    cases
}

// Frozen from the pre-collection costs. Never calibrate the two arms separately.
#[cfg(not(feature = "jit-dump"))]
fn batch_size(jit: bool, name: &str) -> usize {
    let (vm, native) = match name {
        "scalar" => (1536, 8192),
        "fixed" => (320, 4096),
        "growing" => (24, 896),
        "mapping" => (5, 48),
        "repeated" => (64, 4096),
        "product2" | "product3" => (16, 896),
        "product4" | "product16" | "product17" => (12, 16),
        _ => panic!("missing batch size for {name}"),
    };
    if jit { native } else { vm }
}

#[cfg(not(feature = "jit-dump"))]
fn measure(label: &str, expected: i32, count: usize, mut invoke: impl FnMut() -> i32) {
    let mut results = vec![0; count];
    let mut samples = [(0, None); 11];
    for (wall, cpu) in &mut samples {
        let before = thread_cpu_ns();
        let start = Instant::now();
        for result in &mut results {
            *result = invoke();
        }
        *wall = start.elapsed().as_nanos();
        *cpu = before
            .zip(thread_cpu_ns())
            .and_then(|(a, b)| b.checked_sub(a));
        for &result in &results {
            assert_eq!(result, expected, "{label}");
        }
    }
    for (wall, cpu) in samples {
        let cpu = cpu.map(|ns| ns.to_string()).unwrap_or_default();
        println!("batch,{label},{count},{wall},{cpu}");
    }
    samples.sort_unstable_by_key(|s| s.0);
    let count = count as u128;
    println!("time,{label},{}", (samples[5].0 + count / 2) / count);
}

#[cfg(feature = "jit-dump")]
fn measure(label: &str, expected: i32, invoke: impl FnMut() -> i32) {
    let (result, work) = measure_invocation(invoke);
    assert_eq!(result, expected, "{label}");
    let work = work.unwrap();
    println!(
        "work,{label},removed,{},{},{},{},{},{}",
        work.call_replays,
        work.helpers - work.call_replays,
        work.native_calls,
        work.allocations,
        work.allocated_bytes,
        work.collections
    );
}

fn exercise(
    program: &Program,
    schema: Option<&Arc<HostSchema>>,
    jit: bool,
    sample: bool,
    reverse: bool,
    n: i32,
) {
    let mut states: &[_] = if schema.is_some() {
        &["unused", "revoked"]
    } else {
        &["absent"]
    };
    if reverse && schema.is_some() {
        states = &["revoked", "unused"];
    }
    let mut workloads = cases(n);
    if reverse {
        workloads.reverse();
    }
    let backend = if jit { "jit" } else { "vm" };
    for &state in states {
        for (name, expected) in &workloads {
            let label = format!("{EXECUTION_CANCELLATION},{backend},{state},{name}");
            let entry = program.bind::<(i32,), i32>(name).unwrap();
            let mut actor = program.runtime(Default::default());
            if state == "revoked" {
                host::revoke(&mut actor, schema.unwrap());
            }
            actor.start_backend_observation();
            assert_eq!(actor.call(entry, (n,)).unwrap(), *expected, "{label}");
            let counts = actor.take_backend_observation().unwrap();
            assert_eq!(counts.aot, 0);
            assert_eq!(counts.jit > 0, jit, "{label} {counts:?}");
            assert!(counts.jit + counts.interpreted > 0);
            if sample {
                println!("entries,{label},{},{}", counts.interpreted, counts.jit);
                let mut invoke = || actor.call(entry, (n,)).unwrap();
                for _ in 1..3 {
                    assert_eq!(invoke(), *expected, "{label}");
                }
                #[cfg(not(feature = "jit-dump"))]
                measure(&label, *expected, batch_size(jit, name), invoke);
                #[cfg(feature = "jit-dump")]
                measure(&label, *expected, invoke);
            }
        }
    }
}

fn run(n: i32, sample: bool, reverse: bool) {
    let cancel = CancellationToken::default();
    let text = products::source();
    let start = Instant::now();
    let checked = SourceSession::standard(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("storage.kgr", text))
        .unwrap();
    let bytes = source::export(&checked, ArtifactOptions::release())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    println!("export_ns,{},{}", start.elapsed().as_nanos(), bytes.len());
    let order = if reverse {
        [true, false]
    } else {
        [false, true]
    };
    for registered in order {
        for jit in order {
            let (engine, schema) = host::install(registered, &cancel);
            let engine = if jit {
                with_jit(engine, JitMode::Eager).unwrap()
            } else {
                engine
            };
            let direct = source::prepare(&checked, &ArtifactOptions::release().lowering).unwrap();
            products::verify(&direct);
            let program = engine.link(direct, &cancel).unwrap();
            exercise(&program, schema.as_ref(), jit, false, reverse, n);
            drop(program);
            let start = Instant::now();
            let (stripped, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
                .unwrap()
                .into_parts();
            assert!(attachment.is_none());
            let program = {
                products::verify(&stripped);
                engine.link(stripped, &cancel).unwrap()
            };
            println!("load_ns,{registered},{jit},{}", start.elapsed().as_nanos());
            exercise(&program, schema.as_ref(), jit, sample, reverse, n);
        }
    }
}

fn main() {
    run(N, true, env::args_os().any(|arg| arg == "--reverse"));
}

#[cfg(not(feature = "jit-dump"))]
#[test]
fn fixed_batches_cover_every_workload() {
    for (name, expected) in cases(N) {
        for jit in [false, true] {
            let count = batch_size(jit, &name);
            assert!(count > 0);
            let mut calls = 0;
            measure(&name, expected, count, || {
                calls += 1;
                expected
            });
            assert_eq!(calls, 11 * count);
        }
    }
}

#[test]
fn source_and_stripped_storage_controls() {
    run(31, false, false);
}
