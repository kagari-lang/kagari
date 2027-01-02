//! Matched Vec sorts on independent inputs. Only stripped calls are sampled.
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
#[cfg(not(feature = "jit-dump"))]
use kagari_base::observe::thread_cpu_ns;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::measure_invocation;
use kagari_runtime::compact::{Program, Runtime, TypedFunc};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;

const SOURCE: &str = include_str!("../../tests/fixtures/vec-sort.kgr");
// Length, VM calls, eager JIT calls. Never calibrate the two revisions separately.
const SIZES: [(i32, u64, u64); 5] = [
    (2, 512, 2048),
    (8, 128, 512),
    (16, 64, 256),
    (17, 64, 256),
    (256, 4, 16),
];

struct Batch {
    actor: Runtime,
    prepare: TypedFunc<(Vec<i32>, u64), ()>,
    entry: TypedFunc<(u64,), ()>,
    snapshot: TypedFunc<(u64,), Vec<i32>>,
    input: Vec<i32>,
    expected: Vec<i32>,
}

impl Batch {
    fn prepare(&mut self, count: u64) {
        self.actor
            .call(self.prepare, (self.input.clone(), count))
            .unwrap();
        self.actor.collect_idle().unwrap();
    }

    fn invoke(&mut self, slot: u64) {
        self.actor.call(self.entry, (slot,)).unwrap();
    }

    fn check(&mut self, label: &str, count: u64) {
        for slot in 0..count {
            let actual = self.actor.call(self.snapshot, (slot,)).unwrap();
            assert_eq!(actual, self.expected, "{label} slot {slot}");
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
    batch.prepare(1);
    let ((), work) = measure_invocation(|| batch.invoke(0));
    batch.check(label, 1);
    let work = work.unwrap();
    println!(
        "work,{label},{},{},{},{},{},{},{},{}",
        work.call_replays,
        work.helpers - work.call_replays,
        work.native_calls,
        work.allocations,
        work.allocated_bytes,
        work.collections,
        work.copied_bytes,
        work.leaves
    );
}

fn exercise(program: &Program, jit: bool, sample: bool, reverse: bool) {
    let backend = if jit { "jit" } else { "vm" };
    let prepare = program.bind("prepare").unwrap();
    let snapshot = program.bind("snapshot").unwrap();
    let mut cases = Vec::new();
    for (n, vm_calls, jit_calls) in SIZES {
        let count = if cfg!(feature = "jit-dump") {
            1
        } else if jit {
            jit_calls
        } else {
            vm_calls
        };
        let distinct = (n / 2).min(4);
        for (shape, input) in [
            ("sorted", (0..n).collect::<Vec<_>>()),
            ("reverse", (0..n).rev().collect()),
            ("duplicates", (0..n).map(|i| (i * 3) % distinct).collect()),
        ] {
            for operation in ["sort", "sort_by", "sort_by_key"] {
                cases.push((operation, n, shape, input.clone(), count));
            }
        }
    }
    if reverse {
        cases.reverse();
    }
    for (operation, n, shape, input, count) in cases {
        let label = format!("{EXECUTION_CANCELLATION},{backend},{operation},{n},{shape}");
        let mut expected = input.clone();
        expected.sort();
        let mut batch = Batch {
            actor: program.runtime(Default::default()),
            prepare,
            entry: program.bind(operation).unwrap(),
            snapshot,
            input,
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

fn run(sample: bool, reverse: bool) {
    let cancel = CancellationToken::default();
    let checked = SourceSession::standard(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("vec-sort.kgr", SOURCE))
        .unwrap();
    let options = ArtifactOptions::release();
    let bytes = source::export(&checked, options)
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
        let program = engine.link(direct, &cancel).unwrap();
        exercise(&program, jit, false, reverse);
        drop(program);
        let (stripped, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(attachment.is_none());
        let program = engine.link(stripped, &cancel).unwrap();
        exercise(&program, jit, sample, reverse);
    }
}

fn main() {
    run(true, env::args_os().any(|arg| arg == "--reverse"));
}

#[test]
fn source_and_stripped_sort_controls() {
    run(false, false);
}
