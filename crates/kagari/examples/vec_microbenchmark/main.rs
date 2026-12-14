//! Run with `cargo run --locked --release -p kagari --no-default-features --features stdlib
//! --example vec_microbenchmark -- [elements] [samples]`.
//! Use `generate_standard_image -- --check` to verify the embedded provider pairs first.
//!
//! Each sample is one Compact call on a reused runtime. It creates a fresh Vec,
//! pushes all elements without reserving, optionally sorts, then checksums cursor
//! traversal. Reference samples also allocate the objects. Compilation, linking,
//! runtime creation, warmup, and Rust checksum assertions are outside the timer;
//! call overhead and any GC during the call are included. Keys repeat every 32
//! elements; the checksum uses the full serial, not just the key, so it also
//! checks the order within equal-key runs against Rust's stable sort.

use std::{env, error::Error, time::Instant};

use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;

const WORKLOAD: &str = include_str!("workload.kgr");
const WARMUP: usize = 3;

fn expected_checksum(elements: u64, sorted: bool) -> u64 {
    let mut serials: Vec<_> = (0..elements).collect();
    if sorted {
        serials.sort_by_key(|serial| (serial * 17 + 11) % 32);
    }
    serials.into_iter().fold(0, |checksum, serial| {
        (checksum * 131 + serial + 1) % 1_000_000_007
    })
}

fn measure(label: &str, samples: usize, expected: u64, mut run: impl FnMut() -> u64) {
    for _ in 0..WARMUP {
        assert_eq!(run(), expected, "{label} warmup checksum");
    }
    let mut times = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        let checksum = run();
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(checksum, expected, "{label} sample checksum");
        times.push(elapsed);
    }
    times.sort_unstable();
    let median = (times[(samples - 1) / 2] + times[samples / 2]) / 2;
    println!(
        "{label}: checksum={expected} total_ns={} median_ns={median} min_ns={} max_ns={}",
        times.iter().sum::<u128>(),
        times[0],
        times[samples - 1],
    );
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let elements = args
        .next()
        .map(|arg| arg.parse())
        .transpose()?
        .unwrap_or(1024);
    let samples = args
        .next()
        .map(|arg| arg.parse())
        .transpose()?
        .unwrap_or(21);
    if args.next().is_some() || !(64..=8192).contains(&elements) || !(1..=101).contains(&samples) {
        return Err("usage: vec_microbenchmark [elements: 64..=8192] [samples: 1..=101]".into());
    }

    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel)
        .map_err(|error| format!("staging embedded Std source: {error}"))?;
    let checked = session
        .compile_source(SourceFile::new("vec-bench.kgr", WORKLOAD))
        .map_err(|error| format!("checking Vec workload: {error:?}"))?;
    let artifact = export(&checked, Default::default())
        .map_err(|error| format!("exporting Vec workload: {error:?}"))?;
    assert!(artifact.source_package().is_none());
    let engine = portable::installation(Default::default(), &cancel)?.into_engine();
    let program = engine
        .link(artifact.into_parts().0, &cancel)
        .map_err(|error| format!("linking Vec workload against embedded Std: {error:?}"))?;

    println!(
        "backend=compact provider=embedded_std elements={elements} samples={samples} warmup={WARMUP}"
    );
    for (kind, export_name) in [("scalar", "scalar"), ("ref", "references")] {
        let entry = program.bind::<(u64, bool), u64>(export_name)?;
        for (operation, sorted) in [("push_traverse", false), ("push_sort_traverse", true)] {
            let label = format!("{kind}.{operation}");
            let mut runtime = program.runtime(Default::default());
            measure(&label, samples, expected_checksum(elements, sorted), || {
                runtime
                    .call_with_cancel(entry, (elements, sorted), &cancel)
                    .unwrap_or_else(|error| panic!("{label}: {error:?}"))
            });
        }
    }
    Ok(())
}
