use std::{hint::black_box, sync::Arc, time::Instant};

use kagari_mir::passes::OptLevel;

use super::{
    Argument, CancellationToken, FunctionRef, RuntimeLimits, SCALARS, SharedProgram, StagedProgram,
    TypedRoot, Value, Vm, compile_with_level, function,
};

const AGGREGATES: &str = include_str!("../../../tests/fixtures/compact-kernel-aggregates.kgr");
const ARRAYS: &str = include_str!("../../../tests/fixtures/compact-kernel-arrays.kgr");
const CLOSURES: &str = include_str!("../../../tests/fixtures/compact-kernel-closures.kgr");
const INTERFACES: &str = include_str!("../../../tests/fixtures/compact-kernel-interfaces.kgr");

fn measure(
    label: &str,
    vm: &mut Vm,
    slot: FunctionRef,
    args: &[Argument<'_>],
    expected: u64,
    cancel: &CancellationToken,
) {
    const WARMUP: usize = 10_000;
    const RUNS: usize = 200_000;
    let mut invoke = || {
        let Value::Scalar(value) = vm.run(black_box(slot), black_box(args), cancel).unwrap() else {
            panic!("expected scalar probe result");
        };
        black_box(value)
    };
    for _ in 0..WARMUP {
        assert_eq!(invoke(), expected);
    }
    let start = Instant::now();
    let checksum: u64 = (0..RUNS).map(|_| invoke()).sum();
    let elapsed = start.elapsed();
    assert_eq!(checksum, expected * RUNS as u64);
    println!(
        "{label}: warmup={WARMUP} runs={RUNS} run_ns={} checksum={checksum}",
        elapsed.as_nanos()
    );
}

#[test]
#[ignore = "private release-only compact kernel timing probe"]
fn dedicated_execution() {
    let cancel = CancellationToken::default();
    for (label, source, name, expected) in [
        ("scalar", SCALARS, "main", 12),
        ("aggregate", AGGREGATES, "main", 14_325),
        ("array", ARRAYS, "main", 17),
        ("closure", CLOSURES, "ref_run", 78),
    ] {
        let product = compile_with_level(label, source, OptLevel::Release);
        let (_, identity) = function(&product, name);
        let image = StagedProgram::link(product, &cancel).unwrap();
        let slot = image.function_ref(&identity).unwrap();
        let mut vm = Vm::dedicated(image.image, RuntimeLimits::default());
        measure(label, &mut vm, slot, &[], expected, &cancel);
    }

    let product = compile_with_level("interface", INTERFACES, OptLevel::Release);
    let identities = ["make", "counter", "invoke"].map(|name| function(&product, name).1);
    let image = StagedProgram::link(product, &cancel).unwrap();
    let [make, counter, invoke] = identities.map(|id| image.function_ref(&id).unwrap());
    let mut vm = Vm::dedicated(image.image, RuntimeLimits::default());
    let mut root = |slot, scalar| {
        let Value::Ref(root) = vm.run(slot, &[Argument::Scalar(scalar)], &cancel).unwrap() else {
            panic!("expected interface or struct root");
        };
        root
    };
    let view: TypedRoot = root(make, 3);
    let other = root(counter, 7);
    let args = [
        Argument::Ref(&view),
        Argument::Scalar(2),
        Argument::Ref(&other),
    ];
    measure("interface (preboxed)", &mut vm, invoke, &args, 52, &cancel);
}

#[test]
#[ignore = "private release-only idle actor RSS probe; run in isolation"]
fn idle_actor_rss() {
    const ACTORS: usize = 50_000;
    let cancel = CancellationToken::default();
    let product = compile_with_level("rss", SCALARS, OptLevel::Release);
    let image = StagedProgram::link(product, &cancel).unwrap();
    let shared = Arc::new(SharedProgram::new(image));
    let before = resident_bytes();
    let start = Instant::now();
    let mut actors = Vec::with_capacity(ACTORS);
    actors.extend((0..ACTORS).map(|_| Vm::actor(shared.clone(), RuntimeLimits::default())));
    let elapsed = start.elapsed();
    let after = resident_bytes();
    assert_eq!(black_box(&actors).len(), ACTORS);
    assert!(actors.iter().all(|vm| vm.dedicated.is_none()));
    println!(
        "idle: actors={ACTORS} vm_size_bytes={} construct_ns={}",
        size_of::<Vm>(),
        elapsed.as_nanos()
    );
    if let (Some(before), Some(after)) = (before, after) {
        println!(
            "idle: resident_before_bytes={before} resident_after_bytes={after} delta_bytes={}",
            after as i64 - before as i64
        );
    } else {
        println!("idle: process RSS unavailable on this platform");
    }
}

#[cfg(windows)]
fn resident_bytes() -> Option<usize> {
    use std::{ffi::c_void, mem::MaybeUninit};

    #[repr(C)]
    struct MemoryCounters {
        size: u32,
        page_fault_count: u32,
        peak_working_set: usize,
        working_set: usize,
        pool_and_pagefile_usage: [usize; 6],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;

        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut MemoryCounters,
            size: u32,
        ) -> i32;
    }

    let mut counters = MaybeUninit::<MemoryCounters>::uninit();
    // SAFETY: GetCurrentProcess provides a valid pseudo-handle; the buffer has
    // the exact PROCESS_MEMORY_COUNTERS layout and is read only on success.
    unsafe {
        let ok = K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            counters.as_mut_ptr(),
            size_of::<MemoryCounters>() as u32,
        );
        (ok != 0).then(|| counters.assume_init().working_set)
    }
}

#[cfg(target_os = "linux")]
fn resident_bytes() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let rss = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    rss.split_whitespace()
        .next()?
        .parse::<usize>()
        .ok()?
        .checked_mul(1024)
}

#[cfg(target_os = "macos")]
fn resident_bytes() -> Option<usize> {
    use std::{process, str};

    let output = process::Command::new("/bin/ps")
        .args(["-o", "rss=", "-p"])
        .arg(process::id().to_string())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    str::from_utf8(&output.stdout)
        .ok()?
        .trim()
        .parse::<usize>()
        .ok()?
        .checked_mul(1024)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn resident_bytes() -> Option<usize> {
    None
}
