//! Matched storage measurements. The caller owns setup, collection and oracles.

#[cfg(not(feature = "jit-dump"))]
use kagari_base::observe::thread_cpu_ns;
use kagari_runtime::compact::jit::BackendCounts;
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::{InvocationWork, measure_invocation};
use std::env;
#[cfg(not(feature = "jit-dump"))]
use std::{array, fmt::Debug, time::Instant};

pub const SAMPLES: usize = 11;

pub fn reverse() -> bool {
    env::args_os().any(|arg| arg == "--reverse")
}

pub fn ordered<T, const N: usize>(mut items: [T; N], reverse: bool) -> [T; N] {
    if reverse {
        items.reverse();
    }
    items
}

pub fn check_backend(label: &str, counts: BackendCounts, jit: bool) {
    assert_eq!(counts.aot, 0, "{label}");
    assert_eq!(counts.jit > 0, jit, "{label} {counts:?}");
    assert!(counts.jit + counts.interpreted > 0, "{label}");
}

#[cfg(not(feature = "jit-dump"))]
#[derive(Clone, Copy)]
pub struct Sample {
    wall: u128,
    cpu: Option<u64>,
}

#[cfg(not(feature = "jit-dump"))]
impl Sample {
    pub fn report(self, label: &str, calls: usize) -> u128 {
        let cpu = self.cpu.map(|ns| ns.to_string()).unwrap_or_default();
        println!("batch,{label},{calls},{},{cpu}", self.wall);
        self.wall
    }
}

#[cfg(not(feature = "jit-dump"))]
pub fn timed<T>(invoke: impl FnOnce() -> T) -> (T, Sample) {
    let before = thread_cpu_ns();
    let start = Instant::now();
    let result = invoke();
    let wall = start.elapsed().as_nanos();
    let cpu = before
        .zip(thread_cpu_ns())
        .and_then(|(a, b)| b.checked_sub(a));
    (result, Sample { wall, cpu })
}

/// Retain sample order and keep output outside the sequence of timed calls.
#[cfg(not(feature = "jit-dump"))]
pub fn batches(label: &str, calls: usize, mut run: impl FnMut() -> Sample) {
    let mut samples: [_; SAMPLES] = array::from_fn(|_| run());
    for sample in samples {
        sample.report(label, calls);
    }
    samples.sort_unstable_by_key(|s| s.wall);
    let count = calls as u128;
    println!(
        "time,{label},{}",
        (samples[SAMPLES / 2].wall + count / 2) / count
    );
}

#[cfg(not(feature = "jit-dump"))]
pub fn checked<T: Copy + Eq + Debug>(
    label: &str,
    calls: usize,
    expected: T,
    mut invoke: impl FnMut() -> T,
) {
    let mut results = vec![expected; calls];
    batches(label, calls, || {
        let ((), sample) = timed(|| {
            for result in &mut results {
                *result = invoke();
            }
        });
        for result in &results {
            assert_eq!(*result, expected, "{label}");
        }
        sample
    });
}

/// Each call consumes an independent prepared input. Unit outputs need no scratch.
#[cfg(not(feature = "jit-dump"))]
pub fn slots<B, T: Default + Copy>(
    label: &str,
    batch: &mut B,
    calls: usize,
    prepare: impl Fn(&mut B, usize),
    invoke: impl Fn(&mut B, usize) -> T,
    check: impl Fn(&mut B, &str, usize, T),
    _extended: bool,
) {
    let mut results = vec![T::default(); calls];
    batches(label, calls, || {
        prepare(batch, calls);
        let ((), sample) = timed(|| {
            for (slot, result) in results.iter_mut().enumerate() {
                *result = invoke(batch, slot);
            }
        });
        for (slot, &result) in results.iter().enumerate() {
            check(batch, label, slot, result);
        }
        sample
    });
}

#[cfg(feature = "jit-dump")]
pub fn slots<B, T>(
    label: &str,
    batch: &mut B,
    calls: usize,
    prepare: impl Fn(&mut B, usize),
    invoke: impl Fn(&mut B, usize) -> T,
    check: impl Fn(&mut B, &str, usize, T),
    extended: bool,
) {
    assert_eq!(calls, 1);
    prepare(batch, calls);
    let (result, work) = measure_invocation(|| invoke(batch, 0));
    check(batch, label, 0, result);
    collection_work(label, work.unwrap(), extended);
}

#[cfg(feature = "jit-dump")]
pub fn collection_work(label: &str, work: InvocationWork, extended: bool) {
    let extra = if extended {
        format!(",{},{}", work.copied_bytes, work.leaves)
    } else {
        String::new()
    };
    println!(
        "work,{label},{},{},{},{},{},{}{extra}",
        work.call_replays,
        work.helpers - work.call_replays,
        work.native_calls,
        work.allocations,
        work.allocated_bytes,
        work.collections
    );
}

#[cfg(feature = "jit-dump")]
pub fn work(label: &str, w: InvocationWork) {
    println!(
        "work,{label},{},{},{},{},{}",
        w.call_replays, w.native_calls, w.allocations, w.allocated_bytes, w.collections
    );
}
