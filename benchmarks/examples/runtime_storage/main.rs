//! Compact image sharing and retained-body probes.
//! The diagnostic build counts allocation requests instead of timing sharing.

#[path = "../support/changes.rs"]
mod changes;
mod publication;
mod reload;
mod sharing;

use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::Engine;
use kagari_stdlib::portable;
use std::{env, hint::black_box, process::ExitCode, time::Instant};

#[cfg(feature = "diagnostics")]
use kagari_runtime::diagnostics::allocations::Allocator;

#[cfg(feature = "diagnostics")]
#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn engine(cancel: &CancellationToken) -> Engine {
    portable::installation(Default::default(), cancel)
        .unwrap()
        .into_engine()
}

fn sample(name: &str, operations: i32, check: bool, mut action: impl FnMut() -> i32) {
    if check {
        assert_eq!(action(), operations);
        println!("verified,{name},operations={operations}");
        return;
    }
    for _ in 0..3 {
        assert_eq!(black_box(action()), operations);
    }
    let mut times = [0; 11];
    for time in &mut times {
        let start = Instant::now();
        let result = black_box(action());
        *time = start.elapsed().as_nanos();
        assert_eq!(result, operations);
    }
    let samples = times;
    times.sort_unstable();
    println!(
        "execute,{name},operations={operations},median_ns={},min_ns={},max_ns={},samples=11,warmups=3,samples_ns={samples:?}",
        times[5], times[0], times[10]
    );
}

fn run() -> Result<(), &'static str> {
    let mut args = env::args().skip(1).peekable();
    let check = args.peek().is_some_and(|arg| arg == "--check");
    if check {
        args.next();
    }
    let mode = args.next();
    match mode.as_deref() {
        Some("--sharing") => sharing::run(&args.collect::<Vec<_>>(), check),
        Some("--reload") if args.next().is_none() => {
            if cfg!(feature = "diagnostics") && !check {
                return Err("build without diagnostics to time reload, or use --check --reload");
            }
            reload::run(check);
            Ok(())
        }
        Some("--publication") => {
            if cfg!(feature = "diagnostics") && !check {
                return Err("build without diagnostics to time publication");
            }
            publication::run(&args.collect::<Vec<_>>(), check)
        }
        None => {
            Err("the original Vec-backed workload is deferred to NC; select --reload or --sharing")
        }
        _ => Err(
            "expected [--check] --reload, --publication ACTORS WORKERS, or --sharing RUNTIMES FUNCTIONS shared|fresh bytecode",
        ),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
