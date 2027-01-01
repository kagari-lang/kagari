//! H0/H7 replay and publication measurements. Drive from scripts/hot_reload.py.
use kagari::{
    DriveStatus, Engine, Error, JitMode, Program, Result, Runtime, TypedFunc,
    engine::{core_engine, with_jit},
    error::EmbeddingError,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::CompactArtifact,
    edit::rewrite,
    patch::{Function, Part, Patch},
    program::contract::{Export, ExportTarget},
    verify::VerifiedCompactProgram,
    word::Operands,
};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::FutureRoot;
use std::{
    env, fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};

mod demos;

fn engine(mode: &str) -> Result<Engine> {
    match mode {
        "vm" => Engine::builder().build(),
        "eager" => Engine::builder().with_jit(JitMode::Eager).build(),
        "tiered" => Engine::builder().with_jit(JitMode::Tiered).build(),
        _ => panic!("unknown source mode {mode}"),
    }
}

fn source(case: &str, rounds: usize) -> Result<()> {
    let before = fs::read_to_string("before.kgr")?;
    let after = fs::read_to_string("after.kgr")?;
    let program = engine("vm")?.compile(&before)?;
    let high = program.bind::<(), i32>("high")?;
    let mut actor = program.actor();
    let saved = if case == "scale" {
        let visit = program.bind::<(), i32>("visit")?;
        assert_eq!(actor.call(visit, ())?, 22);
        Some((visit, program.bind::<(), i32>("read_visits")?))
    } else {
        None
    };
    assert_eq!(actor.call(high, ())?, 22);
    for round in 0..rounds {
        let (text, expected) = if round % 2 == 0 {
            (&after, 23)
        } else {
            (&before, 22)
        };
        let start = Instant::now();
        program.reload_source(text)?;
        let reload_ns = start.elapsed().as_nanos();
        let entries = actor.jit_entries();
        let start = Instant::now();
        assert_eq!(actor.call(high, ())?, expected);
        let first_ns = start.elapsed().as_nanos();
        assert_eq!(actor.jit_entries(), entries);
        if let Some((visit, reads)) = saved {
            assert_eq!(actor.call(visit, ())?, expected);
            assert_eq!(actor.call(reads, ())?, i32::try_from(round + 2).unwrap());
        }
        println!("round={round} reload_ns={reload_ns} first_ns={first_ns}");
    }
    Ok(())
}

// Build stripped independent patch templates outside the measured process.
// Only the final flat leaf or the concrete apply<T> instances change.
fn strip(history: bool) -> Result<()> {
    let compiler = engine("vm")?;
    let cancel = CancellationToken::default();
    for name in ["before", "after"]
        .into_iter()
        .chain(history.then_some("final"))
    {
        let text = fs::read_to_string(format!("{name}.kgr"))?;
        let bytes = compiler.export_bytes(&text)?;
        if matches!(name, "before" | "final") {
            fs::write(format!("{name}.kbc"), &bytes)?;
        }
        let verified = decode(&bytes, &cancel)?;
        let product = verified.program();
        let owner = &product.modules[product.root.index()];
        let local = product
            .functions
            .iter()
            .filter(|body| body.identity.module() == &owner.identity);
        let generic = text.starts_with("fn apply<");
        let target = if generic {
            "apply"
        } else {
            local
                .clone()
                .filter_map(|body| body.identity.declaration.name())
                .filter_map(|name| Some((name.strip_prefix('f')?.parse::<usize>().ok()?, name)))
                .max()
                .map(|(_, name)| name)
                .unwrap()
        };
        let mut part = Part::new(owner.identity.clone());
        let functions: Vec<_> = local
            .filter(|body| body.identity.declaration.name() == Some(target))
            .map(|body| {
                let mut body = body.clone();
                body.debug = Default::default();
                Function::Replace(body)
            })
            .collect();
        assert_eq!(functions.len(), if generic { 100 } else { 1 });
        part.module.constants = owner.constants.clone();
        let patch = Patch {
            modules: vec![part],
            functions,
            ..Default::default()
        };
        let template = patch.encode([0; 32], &cancel).unwrap();
        fs::write(format!("{name}.patch"), template)?;
    }
    Ok(())
}

fn decode(bytes: &[u8], cancel: &CancellationToken) -> Result<VerifiedCompactProgram> {
    let (product, source) = CompactArtifact::from_bytes(bytes, cancel)?.into_parts();
    assert!(source.is_none());
    Ok(product)
}

fn warm(actor: &mut Runtime, high: TypedFunc<(), i32>, expected: i32, mode: &str) -> Result<()> {
    if mode == "tiered" {
        let start = Instant::now();
        let entries = actor.jit_entries();
        while actor.jit_entries() == entries {
            assert_eq!(actor.call(high, ())?, expected);
            assert!(start.elapsed() < Duration::from_secs(60), "no native entry");
            thread::yield_now();
        }
        println!("native_ns={}", start.elapsed().as_nanos());
    }
    Ok(())
}

fn binary(mode: &str, retain: &str, rounds: usize) -> Result<()> {
    let cancel = CancellationToken::default();
    let base = core_engine(&cancel)?;
    let engine = match mode {
        "vm" => base,
        "tiered" => with_jit(base, JitMode::Tiered).unwrap(),
        "eager" => with_jit(base, JitMode::Eager)?,
        _ => panic!("unknown binary mode {mode}"),
    };
    let mut inputs = vec![fs::read("before.patch")?, fs::read("after.patch")?];
    let history = matches!(retain, "none" | "closure" | "future" | "both");
    if history {
        inputs.push(fs::read("final.patch")?);
    }
    let initial = decode(&fs::read("before.kbc")?, &cancel)?;
    let graph = initial.program();
    let owners = [graph.modules[graph.root.index()].identity.clone()].into();
    let program = engine.link(initial, &cancel)?.into_shared();
    let high = program.bind::<(), i32>("high")?;
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.call(high, ())?, 22);
    warm(&mut actor, high, 22, mode)?;
    let closure = if matches!(retain, "scale" | "generic") {
        None
    } else {
        let saved = program.bind::<(), i32>("saved")?;
        assert_eq!(actor.call(saved, ())?, -1);
        if matches!(retain, "closure" | "both") {
            actor.call(program.bind::<(), ()>("save")?, ())?;
            assert_eq!(actor.call(saved, ())?, 44);
            Some(saved)
        } else {
            None
        }
    };
    let pending = if retain == "future" || retain == "both" {
        let work = program.bind_async::<(FutureRoot<i32>,), i32>("work")?;
        let (wait, done) = actor.pending::<i32>()?;
        let task = actor.submit_with_cancel(work, (&wait,), &cancel)?;
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        Some((done, task))
    } else {
        None
    };
    let mut expected = 22;
    for round in 1..=rounds {
        // Neither a stale initial result nor the preceding edit may
        // satisfy the last assertion when resuming a parked computation.
        let revision = if history && round == rounds {
            2
        } else {
            round % 2
        };
        expected = [22, 23, 24][revision];
        let input = &mut inputs[revision];
        // P3 places the pinned predecessor immediately before the core.
        let base = program.patch_base();
        input[..32].copy_from_slice(&base.directory()?.predecessor());
        let bytes = input.len();
        let start = Instant::now();
        let draft = base.prepare_bytes(input, &owners, &cancel)?;
        let stage_ns = start.elapsed().as_nanos();
        let start = Instant::now();
        program.publish(draft)?;
        let publish_ns = start.elapsed().as_nanos();
        let entries = actor.jit_entries();
        let start = Instant::now();
        assert_eq!(actor.call(high, ())?, expected);
        let first_ns = start.elapsed().as_nanos();
        if mode == "vm" {
            assert_eq!(actor.jit_entries(), entries);
        }
        if let Some(saved) = closure {
            assert_eq!(actor.call(saved, ())?, 22 + expected);
        }
        println!(
            "round={round} patch_bytes={bytes} verify_link_ns={stage_ns} publish_ns={publish_ns} first_ns={first_ns}"
        );
    }
    warm(&mut actor, high, expected, mode)?;
    if let Some((done, task)) = pending {
        assert!(done.complete(7)?);
        assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
        assert_eq!(task.outcome().unwrap().result().unwrap(), 22 + 7 + expected);
    }
    drop(actor);
    Ok(())
}

struct Game {
    mode: &'static str,
    program: Program,
    actor: Runtime,
    tick: TypedFunc<(), i32>,
    score: TypedFunc<(), i32>,
}

impl Game {
    fn new(mode: &'static str) -> Result<Self> {
        let program = engine(mode)?.compile_package("Kagari.toml")?;
        let mut actor = program.actor();
        let tick = program.bind("tick")?;
        let score = program.bind("score")?;
        assert_eq!(actor.call(tick, ())?, 42);
        assert_eq!(actor.call(score, ())?, 10);
        Ok(Self {
            mode,
            program,
            actor,
            tick,
            score,
        })
    }

    fn edit(program: &Program, route: &str, file: &Path, text: &str, reject: bool) -> Result<u128> {
        let start = Instant::now();
        let result = match route {
            "files" => program.reload_files([(file, text)]),
            "package" => program.reload_package(),
            _ => panic!("unknown replay route {route}"),
        };
        let elapsed = start.elapsed().as_nanos();
        if reject {
            let error = result.unwrap_err();
            assert!(
                matches!(&error, Error::Preparation(e) if matches!(&**e, EmbeddingError::Source{message} if message.starts_with("changed installed source declaration") && message.contains("score"))),
                "{error:?}"
            );
        } else {
            result?;
        }
        Ok(elapsed)
    }

    fn check(&mut self, round: usize, edit: &str, reload_ns: u128, expected: i32) -> Result<()> {
        let entries = self.actor.jit_entries();
        let start = Instant::now();
        assert_eq!(self.actor.call(self.tick, ())?, expected);
        let first_ns = start.elapsed().as_nanos();
        assert_eq!(self.actor.jit_entries() > entries, self.mode == "eager");
        assert_eq!(self.actor.call(self.score, ())?, 10);
        println!(
            "engine={} round={round} edit={edit} reload_ns={reload_ns} first_ns={first_ns}",
            self.mode
        );
        Ok(())
    }
}

fn physics(mode: &str, route: &str, rounds: usize) -> Result<()> {
    let parallel = mode == "parallel";
    let mut first = Game::new(if mode == "eager" { "eager" } else { "vm" })?;
    let mut second = parallel.then(|| Game::new("eager")).transpose()?;
    for round in 0..rounds {
        let odd = round % 2 == 1;
        for (edit, expected) in [
            ("leaf", 43),
            ("fanout", if odd { 42 } else { 44 }),
            ("signature", if odd { 42 } else { 44 }),
        ] {
            let reject = edit == "signature";
            let file = Path::new("src").join(format!("{edit}.kgr"));
            let patch = if reject {
                String::from("invalid.kgr")
            } else {
                format!("{edit}-{}.kgr", usize::from(!odd))
            };
            let text = fs::read_to_string(patch)?;
            if route == "package" {
                fs::write(&file, &text)?;
            }
            if let Some(other) = &mut second {
                let (a, b) = thread::scope(|scope| {
                    let peer =
                        scope.spawn(|| Game::edit(&other.program, route, &file, &text, reject));
                    let local = Game::edit(&first.program, route, &file, &text, reject);
                    (local, peer.join().unwrap())
                });
                first.check(round, edit, a?, expected)?;
                other.check(round, edit, b?, expected)?;
            } else {
                let elapsed = Game::edit(&first.program, route, &file, &text, reject)?;
                first.check(round, edit, elapsed, expected)?;
            }
            if reject && route == "package" {
                fs::copy("valid.kgr", &file)?;
            }
        }
    }
    Ok(())
}

fn append() -> Result<()> {
    // Five named helpers follow the generated functions in this input.
    let text = fs::read_to_string("before.kgr")?;
    let engine = engine("vm")?;
    let next = text.replace("f065530() }\npub fn main", "appended() }\npub fn main")
        + "pub fn appended() -> i32 { 20 }\n";
    let cancel = CancellationToken::default();
    let source = engine.compile(&text)?;
    let high = source.bind::<(), i32>("high")?;
    let mut actor = source.actor();
    assert_eq!(actor.call(high, ())?, 22);
    source.reload_source(&next)?;
    assert_eq!(actor.call(high, ())?, 20);
    assert_eq!(actor.call(source.bind::<(), i32>("appended")?, ())?, 20);
    drop((source, actor));

    let initial = decode(&engine.export_bytes(&text)?, &cancel)?;
    let graph = initial.program();
    let owner = graph.modules[graph.root.index()].identity.clone();
    let get = |name: &str| {
        let mut body = graph
            .functions
            .iter()
            .find(|body| body.identity.declaration.name() == Some(name))
            .unwrap()
            .clone();
        body.debug = Default::default();
        body
    };
    let mut callee = get("f000000");
    callee.identity.declaration = DefinitionId::root(owner.clone())
        .unwrap()
        .child(DefinitionKind::Function, "appended", 0)
        .unwrap();
    let identity = callee.identity.clone();
    let mut caller = get("high");
    rewrite(&mut caller, &cancel, |mut op| {
        if let Operands::CallDirect { target, .. } = &mut op.operands {
            *target = 0;
        }
        vec![(op.opcode, op.operands)]
    })
    .unwrap();
    let mut part = Part::new(owner.clone());
    part.module.exports.push(Export {
        name: "appended".into(),
        target: ExportTarget::Function(FunctionRef::new(0)),
    });
    let patch = Patch {
        modules: vec![part],
        functions: vec![Function::Add(callee), Function::Replace(caller)],
        ..Patch::default()
    };
    let binary = core_engine(&cancel)?.link(initial, &cancel)?.into_shared();
    let high = binary.bind::<(), i32>("high")?;
    let mut actor = binary.runtime(Default::default());
    assert_eq!(actor.call(high, ())?, 22);
    let base = binary.patch_base();
    let bytes = patch
        .encode(base.directory()?.predecessor(), &cancel)
        .unwrap();
    binary.publish(base.prepare_bytes(&bytes, &[owner].into(), &cancel)?)?;
    let slot = binary
        .patch_base()
        .directory()?
        .slot(&identity)
        .unwrap()
        .index();
    assert_eq!(slot, 1 << 16);
    assert_eq!(actor.call(high, ())?, 20);
    assert_eq!(actor.call(binary.bind::<(), i32>("appended")?, ())?, 20);
    println!("slot={slot} patch_bytes={}", bytes.len());
    Ok(())
}

fn main() -> Result<()> {
    let args = env::args().collect::<Vec<_>>();
    let rounds = || args.last().unwrap().parse::<usize>().unwrap();
    match args[1].as_str() {
        "source" => source(&args[2], rounds()),
        "strip" => strip(args.get(2).is_some_and(|arg| arg == "history")),
        "append" => append(),
        "binary" => binary(&args[2], &args[3], rounds()),
        "demos" => demos::run(&args[2], &args[3], rounds()),
        "physics" => physics(&args[2], &args[3], rounds()),
        other => panic!("unknown measurement {other}"),
    }
}
