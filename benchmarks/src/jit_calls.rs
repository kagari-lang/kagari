//! Isolated surviving-call controls. Compile once, then link the same
//! stripped artifact in fresh workers with different preparation settings.
use crate::artifact::{benchmark_sdk, compile_artifact, verify_artifact};
use kagari::{JitMode, engine::with_jit};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::COUNT_PRIVATE_ENTRIES;
use kagari_runtime::compact::RuntimeLimits;
use kagari_source::source::SourceFile;
use std::{env, fs, hint::black_box, time::Instant};

pub(super) fn run(checked: bool, args: &[String]) {
    let cancel = CancellationToken::default();
    let (source, engine) = benchmark_sdk();
    if let [mode, path, output] = args
        && mode == "compile"
    {
        let file = SourceFile::new(path.as_str(), fs::read_to_string(path).unwrap());
        let start = Instant::now();
        let bytes = compile_artifact(&source, file, checked, &cancel);
        println!("COMPILE,{}", start.elapsed().as_nanos());
        fs::write(output, bytes).unwrap();
        return;
    }
    let [path, name, input, expected] = args else {
        panic!("jit-calls compile SOURCE KBC or jit-calls KBC EXPORT INPUT EXPECTED");
    };
    let input: i32 = input.parse().unwrap();
    let expected: i32 = expected.parse().unwrap();
    // The diagnostic worker also reports VM allocation and frame counts
    // on the same stripped input. Assert the requested engine in either mode.
    let vm = env::var_os("KAGARI_CALL_VM").is_some();
    let engine = if vm {
        engine
    } else {
        with_jit(engine, JitMode::Eager).unwrap()
    };
    let bytes = fs::read(path).unwrap();
    let start = Instant::now();
    let product = verify_artifact(&bytes, &cancel);
    let verify = start.elapsed();
    let start = Instant::now();
    let program = engine.link(product, &cancel).unwrap();
    let link = start.elapsed();
    assert_eq!(program.overflow_policy().is_checked(), checked);
    println!(
        "SETUP,{},{},{},{}",
        bytes.len(),
        verify.as_nanos(),
        link.as_nanos(),
        program.native_code_bytes()
    );
    let function = program.bind::<(i32,), i32>(name).unwrap();
    let mut limits = RuntimeLimits {
        max_stack_bytes: 32 * 1024 * 1024,
        ..Default::default()
    };
    if let Some(bytes) = env::var_os("KAGARI_CALL_HEAP_BYTES") {
        limits.max_heap_bytes = bytes.to_str().unwrap().parse().unwrap();
    }
    let actor = || program.runtime(limits);
    if COUNT_PRIVATE_ENTRIES {
        let mut probe = actor();
        #[cfg(feature = "jit-call-controls")]
        probe.set_public_jit_entries(true);
        probe.start_backend_observation();
        assert_eq!(probe.call(function, (input,)).unwrap(), expected);
        let counts = probe.take_backend_observation().unwrap();
        if vm {
            assert_eq!((counts.jit, counts.aot), (0, 0));
            assert!(counts.interpreted > 0);
            println!("INTERPRETED,{}", counts.interpreted);
        } else {
            assert_eq!((counts.interpreted, counts.aot), (0, 0));
            println!("PUBLIC,{}", counts.jit);
        }
    }
    let mut runtime = actor();
    assert_eq!(runtime.call(function, (input,)).unwrap(), expected);
    if COUNT_PRIVATE_ENTRIES {
        let before = runtime.jit_entries();
        assert_eq!(runtime.call(function, (input,)).unwrap(), expected);
        println!("PHYSICAL,{}", runtime.jit_entries() - before);
        return;
    }
    let mut batch = |count: i64| {
        let mut sum = 0i64;
        let start = Instant::now();
        for _ in 0..count {
            sum += i64::from(runtime.call(function, (black_box(input),)).unwrap());
        }
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(black_box(sum), i64::from(expected) * count);
        elapsed
    };
    let mut count = 1;
    while batch(count) < 20_000_000 {
        count *= 2;
    }
    for _ in 0..6 {
        batch(count);
    }
    for _ in 0..11 {
        println!("SAMPLE,{count},{}", batch(count));
    }
}
