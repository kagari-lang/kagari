//! Work contracts shared by the generated kernels and the curated matrix.
use crate::execution::{Run, kernel_calls};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{Program, jit::InvocationWork};

pub(crate) const SIZES: [i32; 3] = [16, 64, 256];
pub(crate) const PHASES: [&str; 2] = ["first", "warm"];

pub(crate) fn counters(w: InvocationWork) -> [(&'static str, u64); 9] {
    [
        ("runtime-entry", w.runtime_entries),
        ("private-entry", w.private_entries),
        ("helper", w.helpers as u64),
        ("native-call", w.native_calls as u64),
        ("native-leaf", w.leaves as u64),
        ("allocation", w.allocations as u64),
        ("allocated-byte", w.allocated_bytes as u64),
        ("collection", w.collections as u64),
        ("copied-byte", w.copied_bytes as u64),
    ]
}

/// Repeat each phase on an independently initialized actor. First and warm
/// calls need not have the same cost, but each must repeat at its own phase.
pub(crate) fn sample(
    program: &Program,
    args: (i32, i32, bool),
    expected: &Run,
    case: &str,
    cancel: &CancellationToken,
) -> [Run; 2] {
    let runs = kernel_calls(program, args, cancel);
    let replay = kernel_calls::<2>(program, args, cancel);
    for (phase, (one, two)) in PHASES.into_iter().zip(runs.iter().zip(&replay)) {
        for run in [one, two] {
            assert!(
                run.actual_native && run.events["vm"] == 0,
                "VERIFY execute metamorphic-fallback {case} {phase} {args:?} {}",
                run.events
            );
            assert!(
                expected.equivalent(run),
                "VERIFY execute metamorphic-divergence {case} {phase} {args:?} {}",
                run.events
            );
        }
        assert_eq!(
            one.work, two.work,
            "VERIFY measure metamorphic-counter-drift {case} {phase} {args:?}"
        );
    }
    runs
}
