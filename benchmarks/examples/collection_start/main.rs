//! Collection startup controls. Check both inputs; sample only warm stripped calls.
//! Use `--reverse` to reverse backend and case order. Never time `jit-dump` builds.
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

const SOURCE: &str = include_str!("../../tests/fixtures/collection-start.kgr");

struct Case {
    family: &'static str,
    entry: &'static str,
    suffix: &'static str,
    n: u64,
    // Distinct key count for tables, initial capacity for sequences.
    setup: u64,
    expected: Vec<u64>,
    calls: [usize; 2],
}

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    // Fixed calls per batch [VM, eager JIT], independent of cancellation and trial arm.
    for (n, distinct, suffix) in [
        (0, 0, ""),
        (1, 1, ""),
        (6, 6, ""),
        (7, 7, ""),
        (192, 192, ""),
        (192, 1, "_same"),
        (192, 7, "_few"),
    ] {
        let mut last = vec![0; distinct as usize];
        for i in 0..n {
            last[(i % distinct) as usize] = i + 1;
        }
        for (family, entry, expected) in [
            ("map", "map_from_entries", last),
            ("set", "set_from", (1..=distinct).collect()),
        ] {
            cases.push(Case {
                family,
                entry,
                suffix,
                n,
                setup: distinct,
                expected,
                calls: match n {
                    0 | 1 => [512, 2048],
                    192 => [12, 96],
                    _ => [128, 768],
                },
            });
        }
    }
    for (family, entry) in [
        ("vec", "vec_push"),
        ("deque", "deque_push_front"),
        ("deque", "deque_push_back"),
    ] {
        let growing = [0, 1, 2, 3, 4, 5, 192].map(|n| (n, 0, ""));
        for (n, capacity, suffix) in growing.into_iter().chain([(192, 192, "_reserved")]) {
            let mut expected: Vec<_> = (1..=n).collect();
            if entry == "deque_push_front" {
                expected.reverse();
            }
            cases.push(Case {
                family,
                entry,
                suffix,
                n,
                setup: capacity,
                expected,
                calls: if n == 192 { [48, 384] } else { [1024, 4096] },
            });
        }
    }
    cases
}

struct Batch {
    actor: Runtime,
    prepare: TypedFunc<(u64, u64, u64), ()>,
    entry: TypedFunc<(u64, u64), u64>,
    snapshot: TypedFunc<(u64,), Vec<u64>>,
    case: Case,
}

impl Batch {
    fn new(program: &Program, case: Case) -> Self {
        let family = case.family;
        Self {
            actor: program.runtime(Default::default()),
            prepare: program.bind(&format!("prepare_{family}")).unwrap(),
            entry: program.bind(case.entry).unwrap(),
            snapshot: program.bind(&format!("{family}_snapshot")).unwrap(),
            case,
        }
    }

    fn prepare(&mut self, count: usize) {
        let args = (count as u64, self.case.n, self.case.setup);
        self.actor.call(self.prepare, args).unwrap();
        self.actor.collect_idle().unwrap();
    }

    fn invoke(&mut self, slot: usize) -> u64 {
        self.actor
            .call(self.entry, (slot as u64, self.case.n))
            .unwrap()
    }

    fn check(&mut self, label: &str, slot: usize, result: u64) {
        let expected = &self.case.expected;
        assert_eq!(result, expected.len() as u64, "{label} slot {slot}");
        let actual = self.actor.call(self.snapshot, (slot as u64,)).unwrap();
        assert_eq!(&actual, expected, "{label} slot {slot}");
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
            "{EXECUTION_CANCELLATION},{backend},{}{},{}",
            case.entry, case.suffix, case.n
        );
        let count = if cfg!(feature = "jit-dump") {
            1
        } else {
            case.calls[usize::from(jit)]
        };
        let mut batch = Batch::new(program, case);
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
        .compile_source(SourceFile::new("collection-start.kgr", SOURCE))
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
fn source_and_stripped_collection_start() {
    run(false, true);
}
