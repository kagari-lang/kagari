//! Manual retained-memory probes: checked inputs, no script execution or VM frames.
use crate::test_support::authored;
mod execution;
mod layouts;

use crate::{
    Runtime,
    diagnostics::allocations::{self, Counts},
};
use kagari_bytecode::program::BytecodeProgram;

fn compile(source: &str) -> BytecodeProgram {
    authored::compile("memory.kgr", source, &[]).into_unverified()
}

#[derive(Debug)]
struct Phases {
    setup: Counts,
    cold: Counts,
    warm: Counts,
    repeated: Counts,
    retired: Counts,
}

fn snapshot() -> Counts {
    allocations::current().unwrap()
}

fn compare(label: &str, mut lifecycle: impl FnMut(bool) -> (Phases, Counts)) {
    lifecycle(true);
    let (control, control_total) = lifecycle(false);
    let (prepared, prepared_total) = lifecycle(true);
    println!(
        "{label} control={control:?} prepared={prepared:?} control_total={control_total:?} prepared_total={prepared_total:?}"
    );
    println!(
        "{label} extra_net_bytes setup={} cold={} warm={} repeated={} retired={} teardown={}",
        prepared.setup.net_bytes - control.setup.net_bytes,
        prepared.cold.net_bytes - control.cold.net_bytes,
        prepared.warm.net_bytes - control.warm.net_bytes,
        prepared.repeated.net_bytes - control.repeated.net_bytes,
        prepared.retired.net_bytes - control.retired.net_bytes,
        prepared_total.net_bytes - control_total.net_bytes
    );
    assert_eq!(control_total.net_bytes, 0, "control runtime teardown");
    assert_eq!(prepared_total.net_bytes, 0, "prepared runtime teardown");
}

fn preparation(
    runtime: &mut Runtime,
    mut prepare: impl FnMut(&mut Runtime),
) -> (Counts, Counts, Counts, Counts) {
    runtime.collect_garbage().unwrap();
    let setup = snapshot();
    prepare(runtime);
    runtime.collect_garbage().unwrap();
    let cold = snapshot();
    for _ in 0..2 {
        prepare(runtime);
        runtime.collect_garbage().unwrap();
    }
    let warm = snapshot();
    for _ in 0..30 {
        prepare(runtime);
        runtime.collect_garbage().unwrap();
    }
    (setup, cold, warm, snapshot())
}
