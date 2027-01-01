//! Host embedding costs on one interpreter thread, with a separate allocator build.
mod media;
mod tables;
mod world;

use kagari::Result;
use std::env;

// Use the benchmark binary's counter in this independent example target.
#[cfg(feature = "diagnostics")]
#[path = "../../src/diagnostics/allocations.rs"]
mod allocations;

#[cfg(feature = "diagnostics")]
#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;

#[cfg(not(feature = "diagnostics"))]
use std::{hint::black_box, time::Instant};

fn main() -> Result<()> {
    if env::args().nth(1).as_deref() == Some("--tables") {
        return tables::run();
    }
    world::run()?;
    tables::run()?;
    media::run()
}

fn sample<T>(label: &str, mut run: impl FnMut() -> T, mut check: impl FnMut(&T)) -> T {
    for _ in 0..2 {
        check(&run());
    }
    #[cfg(feature = "diagnostics")]
    {
        let (value, counts) = allocations::measure(run);
        check(&value);
        println!(
            "alloc,{label},requests={},requested_bytes={},net_bytes={},peak_net_bytes={}",
            counts.requests, counts.requested_bytes, counts.net_bytes, counts.peak_net_bytes
        );
        value
    }
    #[cfg(not(feature = "diagnostics"))]
    {
        let mut times = [0; 9];
        let mut retained = None;
        for time in &mut times {
            drop(retained.take());
            let start = Instant::now();
            let value = black_box(run());
            *time = start.elapsed().as_nanos();
            check(&value);
            retained = Some(value);
        }
        times.sort_unstable();
        println!(
            "time,{label},median_ns={},min_ns={},max_ns={}",
            times[4], times[0], times[8]
        );
        retained.unwrap()
    }
}
