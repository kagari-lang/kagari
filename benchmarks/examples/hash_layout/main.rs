//! Matched hash layout controls. Only stripped calls contribute samples.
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

const SOURCE: &str = include_str!("../../tests/fixtures/hash-layout.kgr");

struct Case {
    name: &'static str,
    n: u64,
    expected: u64,
    calls: [usize; 2],
    snapshot: Option<(&'static str, Vec<u64>)>,
}

impl Case {
    fn new(name: &'static str, n: u64, expected: u64, calls: [usize; 2]) -> Self {
        Self {
            name,
            n,
            expected,
            calls,
            snapshot: None,
        }
    }

    fn check_contents(mut self, snapshot: &'static str, values: Vec<u64>) -> Self {
        self.snapshot = Some((snapshot, values));
        self
    }
}

fn cases() -> Vec<Case> {
    let n = 192;
    let probes = 64;
    let payload = |i: u64| 7 * i + 11;
    let weighted = |i| (i + 1) * payload(i);
    let values = || (0..n).map(payload).collect();
    let full = (0..n).map(weighted).sum();
    let colliding = (0..probes).map(weighted).sum();
    let survivors = (1..n).step_by(2).map(weighted).sum();
    let singleton = (0..=n).map(payload).sum();
    // Calls per batch [VM, eager JIT] are fixed across all layouts and cancellation modes.
    vec![
        Case::new("scalar_insert", n, n, [12, 96]).check_contents("scalar_snapshot", values()),
        Case::new("scalar_lookup", n, full, [12, 96]),
        Case::new("mixed_insert", n, n, [12, 96]).check_contents("mixed_snapshot", values()),
        Case::new("mixed_lookup", n, full, [12, 96]),
        Case::new("collision", probes, colliding, [2, 16]),
        Case::new("stride128", probes, colliding, [2, 16]),
        Case::new("tombstones", n, survivors, [12, 96]).check_contents("scalar_snapshot", values()),
        Case::new("singleton", n, singleton, [8, 48]),
        Case::new("dense_scan", n, full, [24, 128]),
        Case::new("sparse_scan", n, full, [24, 128]),
        Case::new("set_insert", n, n, [12, 96]).check_contents("set_snapshot", (1..=n).collect()),
        Case::new("set_lookup", n, n * (n + 1) / 2, [12, 96]),
        Case::new("array", n, full, [1024, 8192]),
    ]
}

type ReadSnapshot = TypedFunc<(u64,), Vec<u64>>;

struct Batch {
    actor: Runtime,
    prepare: TypedFunc<(u64, u64), ()>,
    entry: TypedFunc<(u64, u64), u64>,
    snapshot: Option<(ReadSnapshot, Vec<u64>)>,
    n: u64,
    expected: u64,
}

impl Batch {
    fn new(program: &Program, case: Case) -> Self {
        let entry = match case.name {
            "collision" | "stride128" => "probe",
            "dense_scan" | "sparse_scan" => "scan",
            name => name,
        };
        Self {
            actor: program.runtime(Default::default()),
            prepare: program.bind(&format!("prepare_{}", case.name)).unwrap(),
            entry: program.bind(entry).unwrap(),
            snapshot: case
                .snapshot
                .map(|(name, values)| (program.bind(name).unwrap(), values)),
            n: case.n,
            expected: case.expected,
        }
    }

    fn prepare(&mut self, count: usize) {
        self.actor
            .call(self.prepare, (count as u64, self.n))
            .unwrap();
        self.actor.collect_idle().unwrap();
    }

    fn invoke(&mut self, slot: usize) -> u64 {
        self.actor.call(self.entry, (slot as u64, self.n)).unwrap()
    }

    fn check(&mut self, label: &str, slot: usize, result: u64) {
        assert_eq!(result, self.expected, "{label} slot {slot}");
        if let Some((snapshot, expected)) = &self.snapshot {
            let actual = self.actor.call(*snapshot, (slot as u64,)).unwrap();
            assert_eq!(&actual, expected, "{label} slot {slot}");
        }
    }
}

#[cfg(not(feature = "jit-dump"))]
fn measure(label: &str, batch: &mut Batch, count: usize) {
    let mut results = vec![0; count];
    let mut samples = [(0, None); 11];
    for (wall, cpu) in &mut samples {
        batch.prepare(count);
        let before = thread_cpu_ns();
        let start = Instant::now();
        for (slot, result) in results.iter_mut().enumerate() {
            *result = batch.invoke(slot);
        }
        *wall = start.elapsed().as_nanos();
        *cpu = before
            .zip(thread_cpu_ns())
            .and_then(|(a, b)| b.checked_sub(a));
        for (slot, &result) in results.iter().enumerate() {
            batch.check(label, slot, result);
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
fn measure(label: &str, batch: &mut Batch, count: usize) {
    assert_eq!(count, 1);
    batch.prepare(1);
    let (result, work) = measure_invocation(|| batch.invoke(0));
    batch.check(label, 0, result);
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
    let mut workloads = cases();
    if reverse {
        workloads.reverse();
    }
    for case in workloads {
        let label = format!(
            "{EXECUTION_CANCELLATION},{backend},{},{}",
            case.name, case.n
        );
        let count = if cfg!(feature = "jit-dump") {
            1
        } else {
            case.calls[usize::from(jit)]
        };
        let mut batch = Batch::new(program, case);
        // Exercise a second independent table on the untimed path as well.
        batch.prepare(if sample { 1 } else { 2 });
        batch.actor.start_backend_observation();
        let result = batch.invoke(0);
        let counts = batch.actor.take_backend_observation().unwrap();
        assert_eq!(counts.aot, 0, "{label}");
        assert_eq!(counts.jit > 0, jit, "{label} {counts:?}");
        assert!(counts.interpreted + counts.jit > 0, "{label}");
        batch.check(&label, 0, result);
        if sample {
            println!("entries,{label},{},{}", counts.interpreted, counts.jit);
            for _ in 1..3 {
                batch.prepare(1);
                let result = batch.invoke(0);
                batch.check(&label, 0, result);
            }
            measure(&label, &mut batch, count);
        } else {
            let result = batch.invoke(1);
            batch.check(&label, 1, result);
        }
    }
}

fn run(sample: bool, reverse: bool) {
    let cancel = CancellationToken::default();
    let checked = SourceSession::standard(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("hash-layout.kgr", SOURCE))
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
fn source_and_stripped_hash_controls() {
    run(false, true);
}
