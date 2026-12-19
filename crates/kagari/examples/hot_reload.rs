//! H0/H7 replay and publication measurements. Drive from scripts/hot_reload.py.
use kagari::{
    DriveStatus, Engine, Error, Executable, Result, Runtime, SharedProgram, TypedFunc,
    engine::{core_engine, with_tiered_jit},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_runtime::compact::{FutureRoot, LinkError};
use std::{
    env, fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn engine(mode: &str) -> Result<Engine> {
    match mode {
        "vm" => Engine::builder().build(),
        "eager" => Engine::builder().with_jit().build(),
        _ => panic!("unknown source mode {mode}"),
    }
}

fn source(case: &str, rounds: usize) -> Result<()> {
    let before = fs::read_to_string("before.kgr")?;
    let after = fs::read_to_string("after.kgr")?;
    let program = engine("vm")?.compile(&before)?.into_shared();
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

fn strip() -> Result<()> {
    let compiler = engine("vm")?;
    for name in ["before", "after"] {
        let text = fs::read_to_string(format!("{name}.kgr"))?;
        fs::write(format!("{name}.kbc"), compiler.export_bytes(&text)?)?;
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
        "tiered" => with_tiered_jit(base).unwrap(),
        _ => panic!("unknown binary mode {mode}"),
    };
    let inputs = [fs::read("before.kbc")?, fs::read("after.kbc")?];
    let program = engine
        .link(decode(&inputs[0], &cancel)?, &cancel)?
        .into_shared();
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
        expected = if round % 2 == 1 { 23 } else { 22 };
        let start = Instant::now();
        let verified = decode(&inputs[round % 2], &cancel)?;
        let verify_ns = start.elapsed().as_nanos();
        let bodies = verified.program().functions.len();
        if retain == "generic" {
            let instances = verified
                .program()
                .functions
                .iter()
                .filter(|body| body.identity.declaration.name() == Some("apply"))
                .count();
            assert_eq!(instances, 100);
        }
        let start = Instant::now();
        let draft = program.prepare_update_with::<Error>(&cancel, |_| Ok(verified))?;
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
            "round={round} bodies={bodies} verify_ns={verify_ns} stage_ns={stage_ns} publish_ns={publish_ns} first_ns={first_ns}"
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
    program: SharedProgram,
    actor: Runtime,
    tick: TypedFunc<(), i32>,
    score: TypedFunc<(), i32>,
}

impl Game {
    fn new(mode: &'static str) -> Result<Self> {
        let program = engine(mode)?.compile_package("Kagari.toml")?.into_shared();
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

    fn edit(
        program: &SharedProgram,
        route: &str,
        file: &Path,
        text: &str,
        reject: bool,
    ) -> Result<u128> {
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
                matches!(&error, Error::Link(e) if matches!(**e, LinkError::IncompatibleExports)),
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

fn main() -> Result<()> {
    let args = env::args().collect::<Vec<_>>();
    let rounds = || args.last().unwrap().parse::<usize>().unwrap();
    match args[1].as_str() {
        "source" => source(&args[2], rounds()),
        "strip" => strip(),
        "binary" => binary(&args[2], &args[3], rounds()),
        "physics" => physics(&args[2], &args[3], rounds()),
        other => panic!("unknown measurement {other}"),
    }
}
