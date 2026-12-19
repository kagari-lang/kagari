//! Measure eager JIT execution across installation and publication boundaries.
//! Plain and registered load identical KBC. Scoped rows share a separate package.

mod admission;
// Share the independently authored relocation code exercised by the SDK's
// stripped-bytecode tests. The benchmark chooses the changed roots explicitly.
#[path = "../../../crates/kagari/tests/support/patch.rs"]
mod patch;
mod reload;

use kagari::{Engine, Executable, Result, Runtime, SharedProgram};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{artifact::CompactArtifact, patch::Patch, program::contract::BodyRole};
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::host::{HostField, HostType};
use std::{collections::HashSet, env, hint::black_box, time::Instant};

const N: i32 = 5_000;
const SOURCE: &str = concat!(
    include_str!("allocation.kgr"),
    "\n",
    include_str!("../runtime_storage/reload.kgr")
);

struct Change {
    patch: Patch,
    owners: HashSet<ModuleIdentity>,
}

impl Change {
    // The fixtures contain exactly one closure and one async body where
    // requested. Their ordinary callers are explicit publication roots.
    fn select(bytes: &[u8], names: &[&str]) -> Result<Self> {
        let cancel = CancellationToken::default();
        let input = CompactArtifact::from_bytes(bytes, &cancel)?;
        let product = input.program().program();
        let mut roots: Vec<_> = names
            .iter()
            .map(|name| {
                product
                    .functions
                    .iter()
                    .position(|body| {
                        body.role == BodyRole::Ordinary
                            && body.identity.declaration.name() == Some(*name)
                    })
                    .unwrap()
            })
            .collect();
        for (index, body) in product.functions.iter().enumerate() {
            if (body.role == BodyRole::Captured && names.contains(&"saved"))
                || (body.role == BodyRole::Resume && names.contains(&"work"))
            {
                roots.push(index);
            }
        }
        let (patch, owners) = match roots.as_slice() {
            [index] => patch::replacement(product, *index, &cancel),
            _ => patch::bodies(product, &roots, &cancel),
        };
        Ok(Self { patch, owners })
    }

    fn encode(&self, program: &SharedProgram, cancel: &CancellationToken) -> Vec<u8> {
        self.patch
            .encode(program.patch_predecessor().unwrap(), cancel)
            .unwrap()
    }
}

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

struct Kernel<'a> {
    name: &'a str,
    n: i32,
    frames: u64,
    expected: i32,
}

fn measure(
    actor: &mut Runtime,
    name: &str,
    phase: &str,
    kernel: Kernel<'_>,
    check: bool,
    mut invoke: impl FnMut(&mut Runtime) -> i32,
) {
    let Kernel {
        name: kernel,
        n,
        frames,
        expected,
    } = kernel;
    if check {
        // Check the explicit public route separately from the timed native route.
        actor.set_public_jit_entries(true);
        actor.start_backend_observation();
        let value = invoke(actor);
        let counts = actor.take_backend_observation().unwrap();
        actor.set_public_jit_entries(false);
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
                "{EXECUTION_CANCELLATION},{name},{phase},{kernel},{n},{count},{sample},{ns},{checksum},{entries}"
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
    replacement: &Change,
    mut run: impl FnMut(&str, i32) -> Result<()>,
) -> Result<()> {
    run("before", 0)?;
    let cancel = CancellationToken::default();
    let bytes = setup(name, "encode_patch", || {
        replacement.encode(program, &cancel)
    });
    let draft = setup(name, "prepare_patch", || {
        program.prepare_patch(&bytes, &replacement.owners, &cancel)
    })?;
    setup(name, "publish", || program.publish(draft))?;
    run("after", 1)
}

fn pair(
    engine: &Engine,
    name: &str,
    original: &[u8],
    replacement: &Change,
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
                let case = Kernel {
                    name: kernel,
                    n: N,
                    frames: if kernel == "call" { N as u64 + 1 } else { 1 },
                    expected,
                };
                measure(&mut actor, name, phase, case, check, |actor| {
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
    let replacement = Change::select(&replacement, &["scoped", "read"])?;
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
                Kernel {
                    name: kernel,
                    n: N,
                    frames: 1,
                    expected: N * (N + 1) / 2 + revision,
                },
                check,
                |actor| actor.scope_host(function, &mut input, (N, 1)).unwrap(),
            );
        }
        Ok(())
    })
}

enum Experiment {
    Embedding,
    Reload,
    Admission,
}

fn main() -> Result<()> {
    let mut check = false;
    let mut reverse = false;
    let mut experiment = Experiment::Embedding;
    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--check" => check = true,
            "--reverse" => reverse = true,
            "--reload" if matches!(experiment, Experiment::Embedding) => {
                experiment = Experiment::Reload
            }
            "--admission" if matches!(experiment, Experiment::Embedding) => {
                experiment = Experiment::Admission
            }
            _ => panic!("expected [--check] [--reverse] [--reload | --admission]"),
        }
    }
    #[cfg(feature = "jit-dump")]
    assert!(check, "diagnostic builds require --check");
    let plain = Engine::builder().with_jit().build()?;
    eprintln!("installation,phase,ns");
    println!("cancellation,installation,phase,kernel,n,batch,sample,ns,checksum,jit_entries");
    match experiment {
        Experiment::Reload => return reload::run(&plain, check, reverse),
        Experiment::Admission => return admission::run(&plain, check, reverse),
        Experiment::Embedding => {}
    }
    let registered = Engine::builder()
        .with_jit()
        .module("game", |module| module.host_type::<Input>())?
        .build()?;
    assert_eq!(SOURCE.matches("value + 1").count(), 2);
    let next = SOURCE.replace("value + 1", "value + 2");
    let original = setup("shared", "export_v1", || plain.export_bytes(SOURCE))?;
    let replacement = setup("shared", "export_v2", || plain.export_bytes(&next))?;
    let replacement = Change::select(&replacement, &["direct", "helper"])?;
    let mut cases = [("plain", &plain), ("registered", &registered)];
    if reverse {
        cases.reverse();
    }
    for (name, engine) in cases {
        pair(engine, name, &original, &replacement, check)?;
    }
    scoped(&registered, check)
}
