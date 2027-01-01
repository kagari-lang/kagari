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

#[cfg(not(feature = "jit-dump"))]
fn measure(label: &str, expected: i32, mut invoke: impl FnMut() -> i32) {
    let mut times = [0; 11];
    for ns in &mut times {
        let start = Instant::now();
        let result = invoke();
        *ns = start.elapsed().as_nanos();
        assert_eq!(result, expected, "{label}");
    }
    times.sort_unstable();
    println!("time,{label},{}", times[5]);
}

#[cfg(feature = "jit-dump")]
fn measure(label: &str, expected: i32, invoke: impl FnMut() -> i32) {
    let (result, work) = measure_invocation(invoke);
    assert_eq!(result, expected, "{label}");
    let work = work.unwrap();
    println!(
        "work,{label},{},{},{},{},{},{},{}",
        work.retention_visits,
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

#[test]
fn source_and_stripped_storage_controls() {
    run(31, false, false);
}
