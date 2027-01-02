//! Compare identical operations on separately generated Collections images.
use std::env;
#[cfg(not(feature = "jit-dump"))]
use std::time::Instant;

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
use kagari_runtime::compact::Program;
#[cfg(feature = "jit-dump")]
use kagari_runtime::{
    compact::{RuntimeLimits, jit::measure_invocation},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;

const SOURCE: &str = include_str!("../../tests/fixtures/tree-fanout.kgr");
const N: i32 = 1024;

#[cfg(feature = "jit-dump")]
fn quota(program: &Program, backend: &str) {
    let insert = program.bind::<(i32,), i32>("insert").unwrap();
    let erase = program.bind::<(i32,), i32>("erase").unwrap();
    let fits = |kib: usize| {
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: kib * 1024,
            ..Default::default()
        });
        let (result, work) = measure_invocation(|| {
            actor.call(insert, (N,)).and_then(|len| {
                assert_eq!(len, N);
                actor.call(erase, (N,))
            })
        });
        match result {
            Ok(sum) => {
                assert_eq!(sum, N * (N + 1) / 2);
                Some(work.unwrap().collections)
            }
            Err(error) => {
                assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
                None
            }
        }
    };
    let (mut lo, mut hi) = (1, 1024);
    assert!(fits(hi).is_some());
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if fits(mid).is_some() {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    assert!(fits(lo).is_none());
    println!(
        "quota,{EXECUTION_CANCELLATION},{backend},{lo},{hi},{}",
        fits(hi).unwrap()
    );
}

fn exercise(program: &Program, jit: bool, sample: bool, reverse: bool) {
    let backend = if jit { "jit" } else { "vm" };
    let reset = program.bind::<(), ()>("reset").unwrap();
    let insert = program.bind::<(i32,), i32>("insert").unwrap();
    let sum = N * (N + 1) / 2;
    let scan = (0..N).map(|x| 3 * x + 1).sum::<i32>();
    let mut cases = [
        ("insert", N),
        ("erase", sum),
        ("hits", sum),
        ("misses", N),
        ("short", scan),
        ("full", scan),
    ];
    if reverse {
        cases.reverse();
    }
    for (name, expected) in cases {
        let entry = program.bind::<(i32,), i32>(name).unwrap();
        let mut actor = program.runtime(Default::default());
        let label = format!("{EXECUTION_CANCELLATION},{backend},{name},{N}");
        let repeats = if !sample {
            1
        } else if cfg!(feature = "jit-dump") {
            4
        } else {
            14
        };
        #[cfg(not(feature = "jit-dump"))]
        let mut times = Vec::new();
        for i in 0..repeats {
            if name == "insert" {
                actor.call(reset, ()).unwrap();
            } else if i == 0 || name == "erase" {
                assert_eq!(actor.call(insert, (N,)).unwrap(), N);
            }
            actor.collect_idle().unwrap();
            if i == 0 {
                actor.start_backend_observation();
            }
            #[cfg(feature = "jit-dump")]
            let (result, work) = measure_invocation(|| actor.call(entry, (N,)).unwrap());
            #[cfg(not(feature = "jit-dump"))]
            let (result, ns) = {
                let start = Instant::now();
                let result = actor.call(entry, (N,)).unwrap();
                (result, start.elapsed().as_nanos())
            };
            assert_eq!(result, expected, "{label}");
            if i == 0 {
                let entries = actor.take_backend_observation().unwrap();
                assert_eq!(entries.jit > 0, jit, "{label}");
                assert_eq!(entries.interpreted > 0, !jit, "{label}");
            }
            if i >= 3 {
                #[cfg(feature = "jit-dump")]
                {
                    let w = work.unwrap();
                    println!(
                        "work,{label},{},{},{},{},{}",
                        w.call_replays,
                        w.native_calls,
                        w.allocations,
                        w.allocated_bytes,
                        w.collections
                    );
                }
                #[cfg(not(feature = "jit-dump"))]
                {
                    println!("batch,{label},1,{ns}");
                    times.push(ns);
                }
            }
        }
        #[cfg(not(feature = "jit-dump"))]
        if sample {
            times.sort_unstable();
            println!("time,{label},{}", times[5]);
        }
    }
    #[cfg(feature = "jit-dump")]
    if sample {
        quota(program, backend);
    }
}

fn run(sample: bool, reverse: bool) {
    let cancel = CancellationToken::default();
    let checked = SourceSession::standard(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("tree-fanout.kgr", SOURCE))
        .unwrap();
    let bytes = source::export(&checked, ArtifactOptions::release())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    for jit in [reverse, !reverse] {
        let engine = portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine();
        let engine = if jit {
            with_jit(engine, JitMode::Eager).unwrap()
        } else {
            engine
        };
        let direct = source::prepare(&checked, &ArtifactOptions::release().lowering).unwrap();
        let (stripped, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(attachment.is_none());
        for (input, measure) in [(direct, false), (stripped, sample)] {
            let program = engine.link(input, &cancel).unwrap();
            exercise(&program, jit, measure, reverse);
        }
    }
}

fn main() {
    run(true, env::args_os().any(|a| a == "--reverse"));
}

#[test]
fn source_and_stripped_tree_operations() {
    run(false, false);
}
