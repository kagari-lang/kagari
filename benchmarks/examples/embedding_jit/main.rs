//! Measure eager JIT execution across installation and publication boundaries.
//! Plain and registered load identical KBC. Scoped rows share a separate package.
use kagari::{Engine, Executable, Result, Runtime, SharedProgram};
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::host::{HostField, HostType};
use std::{env, hint::black_box, time::Instant};

const N: i32 = 5_000;
const SOURCE: &str = concat!(
    include_str!("allocation.kgr"),
    "\n",
    include_str!("../runtime_storage/reload.kgr")
);

struct Input {
    delta: i32,
}

impl HostType for Input {
    const NAME: &'static str = "Input";

    fn host_fields() -> Vec<HostField<Self>> {
        vec![HostField::new("delta", |input| &input.delta, None)]
    }
}

fn setup<T>(name: &str, phase: &str, action: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = action();
    eprintln!("{name},{phase},{}", start.elapsed().as_nanos());
    result
}

fn measure(
    actor: &mut Runtime,
    name: &str,
    phase: &str,
    kernel: &str,
    expected: i32,
    check: bool,
    mut invoke: impl FnMut(&mut Runtime) -> i32,
) {
    if check {
        // Observation forces canonical calls. Never use those counts for timing.
        actor.start_backend_observation();
        let value = invoke(actor);
        let counts = actor.take_backend_observation().unwrap();
        let frames = if kernel == "call" { N as u64 + 1 } else { 1 };
        assert_eq!(value, expected);
        assert_eq!((counts.jit, counts.interpreted, counts.aot), (frames, 0, 0));
    }
    let mut batch = |count: i64, sample: Option<u32>| {
        let before = actor.jit_entries();
        let mut checksum = 0i64;
        let start = Instant::now();
        for _ in 0..count {
            checksum += i64::from(black_box(invoke(actor)));
        }
        let ns = start.elapsed().as_nanos();
        let entries = actor.jit_entries() - before;
        assert_eq!(
            checksum,
            count * i64::from(expected),
            "{name}/{phase}/{kernel}"
        );
        assert!(entries >= count as u64, "missing JIT entry for {kernel}");
        if let Some(sample) = sample {
            println!(
                "{EXECUTION_CANCELLATION},{name},{phase},{kernel},{N},{count},{sample},{ns},{checksum},{entries}"
            );
        }
        ns
    };
    if check {
        batch(1, None);
        batch(1, Some(0));
        return;
    }
    let mut count = 1;
    while batch(count, None) < 10_000_000 {
        count *= 2;
    }
    for _ in 0..3 {
        batch(count, None);
    }
    for i in 0..11 {
        batch(count, Some(i));
    }
}

// Keep the actor and its bound functions across publication. Each successor
// changes a returned result so a stale image fails the checksum.
fn phases(
    program: &SharedProgram,
    name: &str,
    replacement: &[u8],
    mut run: impl FnMut(&str, i32) -> Result<()>,
) -> Result<()> {
    run("before", 0)?;
    let draft = setup(name, "prepare_update", || {
        program.prepare_update(replacement)
    })?;
    setup(name, "publish", || program.publish(draft))?;
    run("after", 1)
}

fn pair(
    engine: &Engine,
    name: &str,
    original: &[u8],
    replacement: &[u8],
    check: bool,
) -> Result<()> {
    let program = setup(name, "load_jit", || engine.load_bytes(original))?.into_shared();
    let mut actor = program.actor();
    let bind = |name| program.bind::<(i32,), i32>(name);
    let loops = [("direct", bind("direct")?), ("call", bind("current")?)];
    let objects = [("allocate", bind("allocate")?), ("wrap", bind("wrap")?)];
    phases(&program, name, replacement, |phase, revision| {
        let sum = N * (N + 1) / 2 + N * revision;
        for (cases, expected) in [(&loops, sum), (&objects, N)] {
            for &(kernel, function) in cases {
                measure(&mut actor, name, phase, kernel, expected, check, |actor| {
                    actor.call(function, (N,)).unwrap()
                });
            }
        }
        Ok(())
    })
}

fn scoped(engine: &Engine, check: bool) -> Result<()> {
    let name = "scoped";
    let source = include_str!("scoped.kgr");
    assert_eq!(source.matches("var total = 0").count(), 2);
    let next = source.replace("var total = 0", "var total = 1");
    let bytes = setup(name, "export_v1", || engine.export_bytes(source))?;
    let replacement = setup(name, "export_v2", || engine.export_bytes(&next))?;
    let program = setup(name, "load_jit", || engine.load_bytes(&bytes))?.into_shared();
    let mut actor = program.actor();
    let bind = |kernel| program.bind_scoped::<Input, (i32, i32), i32>(kernel);
    let functions = [("scoped", bind("scoped")?), ("read", bind("read")?)];
    phases(&program, name, &replacement, |phase, revision| {
        for (kernel, function) in &functions {
            let mut input = Input { delta: 9 };
            let result = actor.scope_host(function, &mut input, (1, 1))?;
            assert_eq!(result, revision + if *kernel == "read" { 9 } else { 1 });
            input.delta = 1;
            measure(
                &mut actor,
                name,
                phase,
                kernel,
                N * (N + 1) / 2 + revision,
                check,
                |actor| actor.scope_host(function, &mut input, (N, 1)).unwrap(),
            );
        }
        Ok(())
    })
}

fn main() -> Result<()> {
    let mut check = false;
    let mut reverse = false;
    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--check" => check = true,
            "--reverse" => reverse = true,
            _ => panic!("expected [--check] [--reverse]"),
        }
    }
    #[cfg(feature = "jit-dump")]
    assert!(check, "diagnostic builds require --check");
    let plain = Engine::builder().with_jit().build()?;
    let registered = Engine::builder()
        .with_jit()
        .module("game", |module| module.host_type::<Input>())?
        .build()?;
    assert_eq!(SOURCE.matches("value + 1").count(), 2);
    let next = SOURCE.replace("value + 1", "value + 2");
    eprintln!("installation,phase,ns");
    let original = setup("shared", "export_v1", || plain.export_bytes(SOURCE))?;
    let replacement = setup("shared", "export_v2", || plain.export_bytes(&next))?;
    println!("cancellation,installation,phase,kernel,n,batch,sample,ns,checksum,jit_entries");
    let mut cases = [("plain", &plain), ("registered", &registered)];
    if reverse {
        cases.reverse();
    }
    for (name, engine) in cases {
        pair(engine, name, &original, &replacement, check)?;
    }
    scoped(&registered, check)
}
