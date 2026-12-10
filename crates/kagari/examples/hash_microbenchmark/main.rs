//! Run with `cargo run --locked --release -p kagari --no-default-features --features stdlib
//! --example hash_microbenchmark -- [elements] [samples]`.
//!
//! Each sample is one Compact call on a reused runtime: allocate a fresh map,
//! insert without reserving, then read every key in reverse insertion order.
//! This is end-to-end insert/get time, including payload construction, VM/GC,
//! checksum arithmetic and (for custom keys) the script counter increments.
//! Compilation, linking, runtime creation, warmup and Rust checks are not timed.

use std::{env, error::Error, time::Instant};

use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;

const WORKLOAD: &str = include_str!("workload.kgr");
const WARMUP: usize = 3;
const MODULUS: u64 = 1_000_000_007;

fn expected_checksum(elements: u64) -> u64 {
    (0..elements).rev().fold(0, |checksum, serial| {
        (131 * checksum + 7 * serial + 12) % MODULUS
    })
}

fn expected_callbacks(elements: u64) -> (u64, u64) {
    // Within each equal-hash group of size m, inserts compare 0..m-1
    // candidates and gets compare 1..m, once each: m² comparisons total.
    let tail = elements % 4;
    (2 * elements, (elements / 4) * 16 + tail * tail)
}

fn report_backing(elements: u64, buckets: u64, rows: u64, key_width: u64, value_width: u64) {
    // hash.rs and hash/table.rs: one u32 head per bucket, and one each of
    // next/prev (u32), stored hash (i64), key and value per row of capacity.
    let bytes = 4 * buckets + (4 + 4 + 8 + key_width + value_width) * rows;
    println!(
        "  analytic_lane_backing: widths_B=head:4,next:4,prev:4,hash:8,key:{key_width},value:{value_width} bytes={bytes} bytes/live_entry={bytes}/{elements} ({:.3})",
        bytes as f64 / elements as f64,
    );
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let elements = args
        .next()
        .map(|arg| arg.parse())
        .transpose()?
        .unwrap_or(1536);
    let samples = args
        .next()
        .map(|arg| arg.parse())
        .transpose()?
        .unwrap_or(21);
    if args.next().is_some() || !(64..=8192).contains(&elements) || !(1..=101).contains(&samples) {
        return Err("usage: hash_microbenchmark [elements: 64..=8192] [samples: 1..=101]".into());
    }

    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel)
        .map_err(|error| format!("staging embedded Std source: {error}"))?;
    let checked = session
        .compile_source(SourceFile::new("hash-bench.kgr", WORKLOAD))
        .map_err(|error| format!("checking HashMap workload: {error:?}"))?;
    let artifact = export(&checked, Default::default())
        .map_err(|error| format!("exporting HashMap workload: {error:?}"))?;
    assert!(artifact.source_package().is_none());
    let engine = portable::installation(Default::default(), &cancel)?.into_engine();
    let program = engine
        .link(artifact.into_parts().0, &cancel)
        .map_err(|error| format!("linking HashMap workload against embedded Std: {error:?}"))?;
    let hash_calls = program.bind::<(), u64>("hash_calls")?;
    let eq_calls = program.bind::<(), u64>("eq_calls")?;

    // Fresh tables start at eight buckets and double on overflow of the
    // 3/4 row capacity. Resize commits the requested Layouts without rounding.
    let buckets = (0..)
        .map(|shift| 8u64 << shift)
        .find(|b| elements <= b - b / 4)
        .unwrap();
    let rows = buckets - buckets / 4;
    // LaneKind::Ref uses size_of::<GcSlot>(), a transparent nullable pointer.
    let edge_width = size_of::<usize>() as u64;
    let expected = expected_checksum(elements);
    println!(
        "backend=compact provider=embedded_std elements={elements} samples={samples} warmup={WARMUP} buckets={buckets} row_capacity={rows} load=entries/buckets:{elements}/{buckets} ({:.2}%) debug_assertions={}",
        100.0 * elements as f64 / buckets as f64,
        cfg!(debug_assertions),
    );
    println!(
        "backing excludes owner/lane metadata, referents, allocator overhead and resize staging"
    );
    println!("scoped_temp_root_peak=not_measured (no public peak diagnostic)");
    // A custom-key probe holds the map owner, a promotion slot and the query.
    // Each equality candidate adds two argument roots and one handoff slot,
    // released before the next candidate. The hash handoff has already dropped.
    // This is a probe-path bound, not a VM-wide measurement or scratch capacity.
    println!(
        "analytic_custom_probe_scoped_slots<=6 (including empty handoff slots; recycled per candidate and native call)"
    );

    for (name, key_width, value_width) in [
        ("scalar", 4, 2),
        ("references", 4, edge_width),
        ("custom", edge_width, 2),
    ] {
        let entry = program.bind::<(u64,), u64>(name)?;
        let mut runtime = program.runtime(Default::default());
        let mut times = Vec::with_capacity(samples);
        let mut callbacks = None;
        for iteration in 0..WARMUP + samples {
            let start = Instant::now();
            let result = runtime.call(entry, (elements,), &cancel);
            let elapsed = start.elapsed().as_nanos();
            let checksum = result.map_err(|error| format!("{name} call {iteration}: {error:?}"))?;
            assert_eq!(checksum, expected, "{name} call {iteration} checksum");
            if name == "custom" {
                let actual = (
                    runtime.call(hash_calls, (), &cancel)?,
                    runtime.call(eq_calls, (), &cancel)?,
                );
                assert_eq!(
                    actual,
                    expected_callbacks(elements),
                    "custom call {iteration} callbacks"
                );
                callbacks = Some(actual);
            }
            if iteration >= WARMUP {
                times.push(elapsed);
            }
        }
        times.sort_unstable();
        let median = (times[(samples - 1) / 2] + times[samples / 2]) / 2;
        println!(
            "{name}.insert_get: checksum={expected} median_ns={median} min_ns={} max_ns={}",
            times[0],
            times[samples - 1],
        );
        report_backing(elements, buckets, rows, key_width, value_width);
        if let Some((hash, eq)) = callbacks {
            println!("  per_sample_script_body_entries: Hash::hash={hash} PartialEq::eq={eq}");
        }
    }
    Ok(())
}
