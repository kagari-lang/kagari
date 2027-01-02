use kagari::{Program, Result};
use kagari_bench::storage;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::measure_invocation;

fn expected(step: i32) -> u64 {
    let mut sum = 0;
    let mut count = 0;
    for q in (0..4096_u64).step_by(17) {
        for p in 0..4096_u64 {
            let dx = (p % 64).abs_diff(q % 64);
            let dy = (p / 64).abs_diff(q / 64);
            if dx.max(dy) * step as u64 <= 1 {
                sum += (p + 1) * (q + 1);
                count += 1;
            }
        }
    }
    assert_eq!(
        count,
        match step {
            0 => 987136,
            1 => 2125,
            _ => 241,
        }
    );
    sum
}

fn sample<T>(label: &str, record: bool, f: impl FnOnce() -> T) -> T {
    if !record {
        return f();
    }
    #[cfg(feature = "jit-dump")]
    {
        let (result, work) = measure_invocation(f);
        storage::work(label, work.unwrap());
        result
    }
    #[cfg(not(feature = "jit-dump"))]
    {
        let (result, sample) = storage::timed(f);
        sample.report(label, 1);
        result
    }
}

pub(super) fn exercise(
    program: &Program,
    backend: &str,
    measure: bool,
    reverse: bool,
) -> Result<()> {
    let prepare = program.bind::<(i32,), ()>("prepare")?;
    let reset = program.bind::<(), ()>("reset")?;
    let query = program.bind::<(i32,), u64>("query")?;
    let repeats = if !measure {
        1
    } else if cfg!(feature = "jit-dump") {
        4
    } else {
        3 + storage::SAMPLES
    };
    for step in storage::ordered([1, 1_000_000, 0], reverse) {
        let checksum = expected(step);
        let strategies = [(0, "scan"), (1, "columns"), (2, "grid")];
        for (strategy, case) in storage::ordered(strategies, reverse) {
            let mut actor = program.actor();
            actor.call(prepare, (step,))?;
            let prefix = format!("{EXECUTION_CANCELLATION},{backend}");
            if strategy != 0 {
                let build = program.bind::<(), ()>(&format!("build_{case}"))?;
                let label = format!("{prefix},build_{case},{step}");
                for i in 0..repeats {
                    actor.call(reset, ())?;
                    actor.collect_idle()?;
                    sample(&label, i >= 3, || actor.call(build, ()))?;
                    assert_eq!(actor.call(query, (strategy,))?, checksum, "{label}");
                }
            }
            let label = format!("{prefix},{case},{step}");
            for i in 0..repeats {
                actor.collect_idle()?;
                let result = sample(&label, i >= 3, || actor.call(query, (strategy,)))?;
                assert_eq!(result, checksum, "{label}");
            }
            assert_eq!(actor.jit_entries() > 0, backend == "jit");
        }
    }
    Ok(())
}
