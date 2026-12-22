use kagari::{
    Engine, Executable, Result as KagariResult,
    advanced::{AotBundle, AotPolicy, CancellationToken},
    program::aot::{AotBackend, AotBuild},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::StringRoot;
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::measure_invocation;
use std::{collections::HashMap, env, error::Error, fs, num::NonZeroUsize, time::Instant};
use tempfile::tempdir;

pub(super) fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let n = args
        .next()
        .map(|x| x.parse::<i32>())
        .transpose()?
        .unwrap_or(65536);
    assert!(n > 0);
    let suite = args.next().unwrap_or_default();
    let corpus = match suite.as_str() {
        "" | "dynamic" | "migration" => None,
        "large" | "ascii" => Some(0),
        "mixed" => Some(1),
        "emoji" => Some(2),
        _ => return Err("expected ascii, mixed, emoji, large, dynamic or migration".into()),
    };
    let large = suite == "large";
    let expanded;

    let source = if large {
        expanded = include_str!("memory.kgr").replace(r"a,b\nc,d!", &"abcdefgh".repeat(131072));
        expanded.as_str()
    } else if suite == "dynamic" {
        include_str!("dynamic.kgr")
    } else if suite == "migration" {
        include_str!("migration.kgr")
    } else if corpus.is_some() {
        include_str!("memory.kgr")
    } else {
        include_str!("scalar.kgr")
    };
    let c = CancellationToken::default();
    let vm = Engine::builder().with_stdlib().build()?;
    let jit = Engine::builder().with_stdlib().with_jit().build()?;
    let t = Instant::now();
    let b = vm.export_bytes(source)?;
    println!("export {:?} {} B", t.elapsed(), b.len());
    let t = Instant::now();
    let p = vm.load_bytes(&b)?;
    println!("vm_load {:?}", t.elapsed());
    let t = Instant::now();
    let q = jit.load_bytes(&b)?;
    println!("jit_load {:?}", t.elapsed());
    let t = Instant::now();
    let art = CompactArtifact::from_bytes(&b, &c)?;
    let build = AotBuild::prepare(
        art,
        AotBackend::Cranelift {
            jobs: NonZeroUsize::MIN,
        },
        &c,
    )?
    .unwrap();
    println!("aot_prepare {:?}", t.elapsed());
    let tmp = tempdir()?;
    let dir = tmp.path().join("bundle");
    let t = Instant::now();
    build.publish(&dir, &c)?;
    println!("aot_produce {:?}", t.elapsed());
    for file in fs::read_dir(&dir)? {
        let file = file?;
        println!("bundle {:?} {} B", file.file_name(), file.metadata()?.len());
    }
    let t = Instant::now();
    // SAFETY: private fresh output generated above with these exact bytes.
    let bundle = unsafe { AotBundle::load(&dir, &c) }?;
    println!("aot_load {:?}", t.elapsed());
    let t = Instant::now();
    let r = vm.link_aot(bundle, AotPolicy::AllowFallback, &c)?;
    println!("aot_link {:?}", t.elapsed());
    let names: Vec<_> = source
        .lines()
        .filter_map(|line| {
            line.strip_prefix("pub fn ")?
                .split_once('(')
                .map(|(name, _)| name)
        })
        .filter(|name| *name != "snapshot")
        .filter(|name| !large || matches!(*name, "append" | "growth"))
        .collect();
    assert!(!names.is_empty());
    let mut answers = HashMap::new();
    if let Some(seed) = corpus {
        for &name in &names {
            let expected = memory_result(name, seed, n, large);
            for round in -2..11 {
                answers.insert((name, round), (expected as f64).to_bits());
            }
        }
    } else if suite.is_empty() {
        for round in -2..11 {
            // Alternating bases 1 and 2 raised to -2 give exact binary fractions.
            let tail = if (round + 23) & 1 == 0 { 1.0 } else { 0.25 };
            let sum = f64::from(n / 2) * 1.25 + f64::from(n % 2) * tail;
            answers.insert(("powival", round), sum.to_bits());
        }
    } else if suite == "migration" {
        for round in -2..11 {
            let seed = round + 23;
            answers.insert(("zero", round), (seed as f64).to_bits());
            answers.insert(("nul", round), ((seed + n) as f64).to_bits());
        }
    }
    for (mode, program) in [("vm", p), ("jit", q), ("aot", r)] {
        let mut actor = program.actor();
        let mut times = vec![vec![]; names.len()];
        let funcs = names
            .iter()
            .map(|name| program.bind::<(i32, i32), f64>(name))
            .collect::<KagariResult<Vec<_>>>()?;
        for round in -2i32..if cfg!(feature = "jit-dump") { 0 } else { 11 } {
            for j in 0..funcs.len() {
                let i = (j + round.rem_euclid(names.len() as i32) as usize * 11) % funcs.len();
                let name = names[i];
                let case = name.split('_').next().unwrap();
                if round < 0 {
                    actor.start_backend_observation();
                }
                let t = Instant::now();
                #[cfg(feature = "jit-dump")]
                let v = {
                    let (v, work) = measure_invocation(|| {
                        actor.call(funcs[i], (n, corpus.unwrap_or(round + 23)))
                    });
                    let work = work.unwrap();
                    println!("work {mode} {name} {round} {work:?}");
                    if mode == "jit" && suite == "dynamic" {
                        assert_eq!(
                            (work.runtime_entries, work.private_entries),
                            (1, 0),
                            "{name}"
                        );
                        assert_eq!(
                            (work.helpers, work.native_calls, work.leaves),
                            (0, 0, 0),
                            "{name}"
                        );
                    } else if suite.is_empty() && matches!(name, "sinval_lib" | "powival_lib") {
                        // Only the installed VM and JIT can select sin directly.
                        // Offline Std calls and the generic powi control use Native.
                        let calls = if mode == "aot" || name == "powival_lib" {
                            n as usize
                        } else {
                            0
                        };
                        let helpers = if mode == "vm" { 0 } else { calls };
                        assert_eq!(
                            (work.helpers, work.native_calls, work.leaves),
                            (helpers, calls, 0),
                            "{mode} {name} round {round}"
                        );
                    }
                    v?
                };
                #[cfg(not(feature = "jit-dump"))]
                let v = actor.call(funcs[i], (n, corpus.unwrap_or(round + 23)))?;
                let ns = t.elapsed().as_nanos();
                if round < 0 {
                    let counts = actor.take_backend_observation().unwrap();
                    println!(
                        "route {mode} {name} {round} {} {} {}",
                        counts.interpreted, counts.jit, counts.aot
                    );
                    match mode {
                        "vm" => assert!(counts.interpreted > 0 && counts.jit + counts.aot == 0),
                        "jit" => assert!(counts.jit > 0 && counts.interpreted + counts.aot == 0),
                        _ => assert!(counts.aot > 0 && counts.interpreted + counts.jit == 0),
                    }
                }
                assert_eq!(
                    *answers.entry((case, round)).or_insert(v.to_bits()),
                    v.to_bits(),
                    "{mode} {name}"
                );
                if round >= 0 {
                    times[i].push(ns);
                }
            }
        }
        // Check the same builder loop after measuring it. Materializing
        // the whole result in every timed call would measure another copy.
        if let Some(seed) = corpus {
            let snapshot = program.bind::<(i32, i32, bool), StringRoot>("snapshot")?;
            let expected = if large {
                "abcdefgh".repeat(131072 * n as usize)
            } else {
                corpus_text(seed as usize).repeat(n as usize)
            };
            for reserve in [true, false] {
                let value = actor.call(snapshot, (n, seed, reserve))?;
                assert!(
                    actor.string(&value)? == expected,
                    "{mode} builder bytes, reserve={reserve}"
                );
            }
        }
        for (name, t) in names.iter().zip(times.iter_mut()) {
            if t.is_empty() {
                continue;
            }
            t.sort_unstable();
            println!(
                "ns {mode} {name} {:.3} {:.3} {:.3}",
                t[5] as f64 / n as f64,
                t[2] as f64 / n as f64,
                t[8] as f64 / n as f64
            );
        }
    }
    Ok(())
}

fn corpus_text(seed: usize) -> &'static str {
    [
        "a,b\nc,d!",
        "a,\u{754c}\n\u{3b2},d!",
        "a,\u{1f642}\n\u{1f30f},d!",
    ][seed]
}

fn memory_result(name: &str, seed: i32, n: i32, large: bool) -> usize {
    let seed = seed as usize;
    let n = n as usize;
    let text = corpus_text(seed);
    let len = text.len();
    n * match name {
        "bytescan" => text.bytes().map(usize::from).sum(),
        "charscan" => text.chars().map(|ch| ch as usize).sum(),
        "tokens" => 3,
        "boundary" => return (0..n).filter(|i| text.is_char_boundary(i % len)).count(),
        "compare" => return (0..n).filter(|i| i % 3 == seed).count(),
        "length" => len,
        "count" => text.chars().count(),
        "prefix" | "suffix" => 1,
        "lines" | "search" => len - 1,
        "slice" | "split" => len - 2,
        "append" | "growth" => {
            if large {
                1 << 20
            } else {
                len
            }
        }
        "concat" => 2 * len,
        "interpolate" => 2 * len + 1,
        // The head reaches slot 1 immediately and slot 64 on move 64.
        "arraycopy" => return n * (2 * seed + 1) + n.saturating_sub(63),
        "buffered" => return (n + n.saturating_sub(63)) * (seed + 1),
        _ => panic!("missing oracle for {name}"),
    }
}
