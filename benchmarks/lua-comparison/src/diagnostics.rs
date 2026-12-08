//! Allocation accounting in a separate build from throughput measurements.
use kagari_runtime::diagnostics::allocations;

#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;

pub(super) fn measure(label: &str, expected: i32, mut run_entry: impl FnMut() -> i32) {
    emit(label, "cold", expected, &mut run_entry);
    for _ in 0..2 {
        assert_eq!(run_entry(), expected);
    }
    emit(label, "warm", expected, &mut run_entry);
}

fn emit(label: &str, phase: &str, expected: i32, run_entry: impl FnOnce() -> i32) {
    let (result, counts) = allocations::measure(run_entry);
    assert_eq!(result, expected);
    println!(
        "DIAGNOSTIC,{label},phase={phase},requests={},requested_bytes={},net_bytes={}",
        counts.requests, counts.requested_bytes, counts.net_bytes,
    );
}
