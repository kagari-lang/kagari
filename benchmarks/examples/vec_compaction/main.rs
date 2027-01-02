//! Matched Vec compaction calls on independent, prebuilt inputs.
use std::{env, time::Instant};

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
use kagari_runtime::compact::{Program, Runtime, TypedFunc};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;

const SOURCE: &str = include_str!("../../tests/fixtures/vec-compaction.kgr");
const N: i32 = 65_536;

fn cases(n: i32) -> [(&'static str, &'static str, Vec<i32>); 7] {
    let all: Vec<_> = (1..=n).rev().collect();
    // An early gap makes even one rejection move almost the entire suffix.
    let mut negative = all.clone();
    negative[1] = -1;
    let mut duplicate = all.clone();
    duplicate[1] = duplicate[0];
    let sparse = (0..n)
        .map(|i| if i % 4 == 0 { n - i } else { -1 })
        .collect();
    let runs = (0..n).map(|i| n - i / 4).collect();
    [
        ("build", "control", all.clone()),
        ("retain", "all", all.clone()),
        ("retain", "one", negative),
        ("retain", "dense", sparse),
        ("dedup", "all", all),
        ("dedup", "one", duplicate),
        ("dedup", "dense", runs),
    ]
}

struct Batch {
    actor: Runtime,
    build: Option<TypedFunc<(u64,), ()>>,
    entry: TypedFunc<(u64,), ()>,
    snapshot: TypedFunc<(u64,), Vec<i32>>,
    expected: Vec<i32>,
}

impl Batch {
    fn prepare(&mut self, count: u64) {
        if let Some(build) = self.build {
            for slot in 0..count {
                self.actor.call(build, (slot,)).unwrap();
            }
        }
        // Discard old vectors and verification arrays before opening the window.
        self.actor.collect_idle().unwrap();
    }

    fn invoke(&mut self, slot: u64) {
        self.actor.call(self.entry, (slot,)).unwrap();
    }

    fn check(&mut self, label: &str, count: u64) {
        for slot in 0..count {
            let actual = self.actor.call(self.snapshot, (slot,)).unwrap();
            assert_eq!(actual.len(), self.expected.len(), "{label} slot {slot}");
            for (i, (value, expected)) in actual.iter().zip(&self.expected).enumerate() {
                assert_eq!(value, expected, "{label} slot {slot} index {i}");
            }
        }
    }
}

#[cfg(not(feature = "jit-dump"))]
fn measure(label: &str, batch: &mut Batch, count: u64) {
    let mut samples = [(0, None); 11];
    for (wall, cpu) in &mut samples {
        batch.prepare(count);
        let before = thread_cpu_ns();
        let start = Instant::now();
        for slot in 0..count {
            batch.invoke(slot);
        }
        *wall = start.elapsed().as_nanos();
        *cpu = before
            .zip(thread_cpu_ns())
            .and_then(|(a, b)| b.checked_sub(a));
        batch.check(label, count);
    }
    for (wall, cpu) in samples {
        let cpu = cpu.map(|ns| ns.to_string()).unwrap_or_default();
        println!("batch,{label},{count},{wall},{cpu}");
    }
    samples.sort_unstable_by_key(|s| s.0);
    let count = u128::from(count);
    println!("time,{label},{}", (samples[5].0 + count / 2) / count);
}

#[cfg(feature = "jit-dump")]
fn measure(label: &str, batch: &mut Batch, count: u64) {
    assert_eq!(count, 1);
    batch.prepare(count);
    let ((), work) = measure_invocation(|| batch.invoke(0));
    batch.check(label, count);
    let work = work.unwrap();
    println!(
        "work,{label},{},{},{},{},{},{}",
        work.call_replays,
        work.helpers - work.call_replays,
        work.native_calls,
        work.allocations,
        work.allocated_bytes,
        work.collections
    );
}

fn exercise(program: &Program, jit: bool, sample: bool, reverse: bool, n: i32) {
    let backend = if jit { "jit" } else { "vm" };
    let count = if !sample || cfg!(feature = "jit-dump") {
        1
    } else if jit {
        8
    } else {
        2
    };
    let seed = program.bind::<(Vec<i32>, u64), ()>("seed").unwrap();
    let build = program.bind::<(u64,), ()>("build").unwrap();
    let snapshot = program.bind::<(u64,), Vec<i32>>("snapshot").unwrap();
    let mut workloads = cases(n);
    if reverse {
        workloads.reverse();
    }
    for (operation, shape, input) in workloads {
        let label = format!("{EXECUTION_CANCELLATION},{backend},{operation},{shape}");
        let mut expected = input.clone();
        match operation {
            "retain" => expected.retain(|&value| value >= 0),
            "dedup" => expected.dedup(),
            "build" => (),
            _ => unreachable!(),
        }
        let mut actor = program.runtime(Default::default());
        actor.call(seed, (input, count)).unwrap();
        let mut batch = Batch {
            actor,
            build: (operation != "build").then_some(build),
            entry: program.bind(operation).unwrap(),
            snapshot,
            expected,
        };
        batch.prepare(1);
        batch.actor.start_backend_observation();
        batch.invoke(0);
        let counts = batch.actor.take_backend_observation().unwrap();
        assert_eq!(counts.aot, 0);
        assert_eq!(counts.jit > 0, jit, "{label} {counts:?}");
        assert!(counts.jit + counts.interpreted > 0);
        batch.check(&label, 1);
        if sample {
            println!("entries,{label},{},{}", counts.interpreted, counts.jit);
            for _ in 1..3 {
                batch.prepare(1);
                batch.invoke(0);
                batch.check(&label, 1);
            }
            measure(&label, &mut batch, count);
        }
    }
}

fn run(n: i32, sample: bool, reverse: bool) {
    let cancel = CancellationToken::default();
    let start = Instant::now();
    let checked = SourceSession::standard(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("vec-compaction.kgr", SOURCE))
        .unwrap();
    let bytes = source::export(&checked, ArtifactOptions::release())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    println!("export_ns,{},{}", start.elapsed().as_nanos(), bytes.len());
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
        let program = engine.link(direct, &cancel).unwrap();
        exercise(&program, jit, false, reverse, n);
        drop(program);
        let start = Instant::now();
        let (stripped, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(attachment.is_none());
        let program = engine.link(stripped, &cancel).unwrap();
        println!("load_ns,{jit},{}", start.elapsed().as_nanos());
        exercise(&program, jit, sample, reverse, n);
    }
}

fn main() {
    run(N, true, env::args_os().any(|arg| arg == "--reverse"));
}

#[test]
fn source_and_stripped_compaction_controls() {
    run(31, false, false);
}
