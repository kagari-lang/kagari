//! Fresh-process startup and steady entry controls for precompiled KAPP.
//! Run via `uv run python scripts/hot_startup.py` from the workspace root.
use kagari::{
    JitMode,
    engine::{
        core_engine,
        source::{SourceSession, export, standalone::SourceMode},
        with_jit,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::{AdmissionMode, admit};
use kagari_codegen::compact::CompactJitCompiler;
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::jit::{JitBody, JitImage, JitTargets};
use kagari_runtime::compact::{
    SharedProgram,
    jit::{JitPreparation, JitPreparationError},
};
use serde_json::json;
use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(120);

fn prepare(source: &Path, output: &Path) {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let input = session
        .compile_standalone(source, SourceMode::ModuleTree, None, &cancel)
        .unwrap();
    let artifact = export(&input.checked, Default::default()).unwrap();
    let bytes = artifact.to_application_bytes(&cancel).unwrap();
    fs::write(output, &bytes).unwrap();
    println!("{} files, {} KAPP bytes", input.inputs.len(), bytes.len());
}

struct Backend {
    compiler: CraneliftBackend,
    gate: Mutex<Option<(Sender<()>, Receiver<()>)>>,
    entries: Arc<AtomicUsize>,
}

// SAFETY: The backend sees the unchanged verified projection and the runtime
// gets its exact image. Only the first gated job waits before compilation.
unsafe impl JitPreparation for Backend {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        targets: JitTargets,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        if let Some((ready, release)) = self.gate.lock().unwrap().take() {
            ready.send(()).unwrap();
            release.recv_timeout(TIMEOUT).unwrap();
        }
        cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
        let image = self
            .compiler
            .compile_jit(bodies, targets, cancel)
            .map_err(|e| JitPreparationError::Compile(format!("{e:?}")))?;
        cancel.check().map_err(|_| JitPreparationError::Cancelled)?;
        self.entries.store(image.entry_count(), Ordering::Relaxed);
        Ok(image)
    }
}

fn steady(program: &SharedProgram, actors: usize, native: bool) -> f64 {
    const CALLS: usize = 100_000;
    let low = program.bind::<(), i32>("low").unwrap();
    let barrier = Barrier::new(actors);
    let elapsed = thread::scope(|scope| {
        let run = || {
            let mut actor = program.runtime(Default::default());
            for _ in 0..128 {
                assert_eq!(actor.call(low, ()).unwrap(), 20);
            }
            let before = actor.jit_entries();
            barrier.wait();
            let start = Instant::now();
            for _ in 0..CALLS {
                assert_eq!(actor.call(low, ()).unwrap(), 20);
            }
            let ns = start.elapsed().as_nanos();
            let entries = actor.jit_entries() - before;
            if native {
                assert!(entries >= CALLS as u64);
            } else {
                assert_eq!(entries, 0);
            }
            ns
        };
        let workers: Vec<_> = (0..actors).map(|_| scope.spawn(run)).collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .sum::<u128>()
    });
    elapsed as f64 / (actors * CALLS) as f64
}

/// Separate outer VM entry from one ordinary script call on the flat graph.
fn vm_entry(path: &Path) {
    let cancel = CancellationToken::default();
    let engine = core_engine(&cancel).unwrap();
    let bytes = fs::read(path).unwrap();
    let verified = admit(&bytes, &[], AdmissionMode::Execution, &cancel).unwrap();
    let program = engine.link(verified, &cancel).unwrap();
    let leaf = program.bind::<(), i32>("f000000").unwrap();
    let wrapper = program.bind::<(), i32>("low").unwrap();
    let mut fixed = program.runtime(Default::default());
    let shared = program.into_shared();
    let mut current = shared.runtime(Default::default());
    let mut samples = [[0.0; 8]; 4];
    for round in 0..8 {
        for offset in 0..4 {
            let i = (round + offset) % 4;
            let actor = if i < 2 { &mut fixed } else { &mut current };
            let handle = if i % 2 == 0 { leaf } else { wrapper };
            for _ in 0..128 {
                assert_eq!(actor.call(handle, ()).unwrap(), 20);
            }
            let start = Instant::now();
            for _ in 0..100_000 {
                assert_eq!(actor.call(handle, ()).unwrap(), 20);
            }
            samples[i][round] = start.elapsed().as_nanos() as f64 / 100_000.0;
            assert_eq!(actor.jit_entries(), 0);
        }
    }
    let results = samples.map(|mut row| {
        row.sort_unstable_by(f64::total_cmp);
        (row[3] + row[4]) / 2.0
    });
    println!(
        "{}",
        json!({"fixed_ns": &results[..2], "shared_ns": &results[2..]})
    );
}

fn measure(mode: &str, path: &Path) {
    let start = Instant::now();
    let cancel = CancellationToken::default();
    let engine = core_engine(&cancel).unwrap();
    let (ready, blocked) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    let eager_entries = Arc::new(AtomicUsize::new(0));
    let engine = match mode {
        "vm" => engine,
        "tiered" => with_jit(engine, JitMode::Tiered).unwrap(),
        "eager" | "gate" => {
            let backend = Arc::new(Backend {
                compiler: CraneliftBackend::for_host().unwrap(),
                gate: Mutex::new((mode == "gate").then_some((ready, release))),
                entries: eager_entries.clone(),
            });
            if mode == "gate" {
                engine.with_jit(JitMode::Tiered, backend)
            } else {
                engine.require_jit_entry().with_jit(JitMode::Eager, backend)
            }
        }
        _ => panic!("expected vm, tiered, gate or eager"),
    };
    let setup = Instant::now();
    let bytes = fs::read(path).unwrap();
    let read = Instant::now();
    let verified = admit(&bytes, &[], AdmissionMode::Execution, &cancel).unwrap();
    drop(bytes);
    let bodies = verified.program().functions.len();
    let checked = Instant::now();
    let linked = engine.link(verified, &cancel).unwrap();
    let eager_bytes = linked.native_code_bytes();
    let program = linked.into_shared();
    let link = Instant::now();
    let mut actor = program.runtime(Default::default());
    let created = Instant::now();
    let low = program.bind::<(), i32>("low").unwrap();
    let high = program.bind::<(), i32>("high").unwrap();
    let bound = Instant::now();
    if mode == "gate" {
        let mut sampler = program.runtime(Default::default());
        for _ in 0..128 {
            assert_eq!(sampler.call(low, ()).unwrap(), 20);
        }
        blocked.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(sampler.jit_entries(), 0);
        actor.start_backend_observation();
    }
    let tick = Instant::now();
    assert_eq!(
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
    let first = Instant::now();
    println!("42");
    io::stdout().flush().unwrap();
    assert_eq!(actor.jit_entries() > 0, mode == "eager");
    assert_eq!(actor.call(low, ()).unwrap(), 20);
    assert_eq!(actor.call(high, ()).unwrap(), 22);
    if mode == "gate" {
        let seen = actor.take_backend_observation().unwrap();
        assert!(seen.interpreted >= 3);
        assert_eq!(seen.jit, 0);
        assert_eq!(program.tiered_stats().unwrap().entries, 0);
        resume.send(()).unwrap();
    }
    let mut native = (mode == "eager").then_some(first);
    let mut samples = Vec::new();
    while samples.len() < 1024 || (mode != "vm" && native.is_none()) {
        let now = Instant::now();
        assert_eq!(actor.call(low, ()).unwrap(), 20);
        let finish = Instant::now();
        samples.push((finish - now).as_nanos());
        if native.is_none() && actor.jit_entries() > 0 {
            native = Some(finish);
        }
        assert!(finish - first < TIMEOUT, "{:?}", program.tiered_stats());
    }
    samples.sort_unstable();
    let percentile = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
    let single = steady(&program, 1, mode != "vm");
    let shared = steady(&program, 4, mode != "vm");
    if mode == "gate" {
        // A native callee beneath an interpreted low would also increment
        // jit_entries. Require the sampled wrapper itself to enter native code.
        actor.start_backend_observation();
        assert_eq!(actor.call(low, ()).unwrap(), 20);
        let seen = actor.take_backend_observation().unwrap();
        assert!(seen.jit > 0);
        assert_eq!(seen.interpreted, 0);
    }
    let (entries, text) = if let Some(stats) = program.tiered_stats() {
        assert!(stats.first_error.is_none(), "{stats:?}");
        // Only low and its sole direct callee are hot.
        assert!((1..=2).contains(&stats.entries), "{stats:?}");
        (stats.entries, stats.code_bytes)
    } else {
        (eager_entries.load(Ordering::Relaxed), eager_bytes)
    };
    println!(
        "{}",
        json!({
            "setup_ns": (setup-start).as_nanos(), "read_ns": (read-setup).as_nanos(),
            "verify_ns": (checked-read).as_nanos(), "link_ns": (link-checked).as_nanos(),
            "actor_ns": (created-link).as_nanos(), "bind_ns": (bound-created).as_nanos(),
            "first_ns": (first-tick).as_nanos(),
            "native_after_first_ns": native.map(|t| (t-first).as_nanos()),
            "warm_calls": samples.len(),
            "warm_ns": [percentile(50), percentile(95), percentile(99), percentile(100)],
            "steady_ns": [single, shared], "bodies": bodies, "entries": entries, "text": text,
        })
    );
}

fn main() {
    let args: Vec<_> = env::args().collect();
    if args[1] == "prepare" {
        prepare(Path::new(&args[2]), Path::new(&args[3]));
    } else if args[1] == "vm-entry" {
        vm_entry(Path::new(&args[2]));
    } else {
        measure(&args[1], Path::new(&args[2]));
    }
}
