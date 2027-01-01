use kagari::{Engine, JitMode, Result as KagariResult};
use kagari_runtime::compact::StringRoot;
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::measure_invocation;
use std::{collections::HashMap, env, error::Error, time::Instant};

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
    let vm = Engine::builder().with_stdlib().build()?;
    let jit = Engine::builder()
        .with_stdlib()
        .with_jit(JitMode::Eager)
        .build()?;
    let t = Instant::now();
    let b = vm.export_bytes(source)?;
    println!("export {:?} {} B", t.elapsed(), b.len());
    let t = Instant::now();
    let p = vm.load_bytes(&b)?;
    println!("vm_load {:?}", t.elapsed());
    let t = Instant::now();
    let q = jit.load_bytes(&b)?;
    println!("jit_load {:?}", t.elapsed());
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
            // Compute all three add controls independently of the Script
            // branches. One quarter overflow on a complete cycle.
            let mut narrow = 0.0f64;
            let mut wide = 0.0f64;
            let mut pair = 0.0f64;
            for i in 0..n {
                let z = ((i & 511) * 73 + round + 23) & 511;
                narrow += f64::from((i32::MAX - 511 + z).checked_add(128).unwrap_or(0));
                let x = u64::MAX - 511 + z as u64;
                let sum = x.checked_add(128).unwrap_or(0);
                wide += ((sum >> 32) ^ (sum & 511)) as f64;
                let (sum, carry) = x.overflowing_add(128);
                pair += ((sum & 511) | (u64::from(carry) << 9)) as f64;
            }
            answers.insert(("checked", round), narrow.to_bits());
            answers.insert(("wideadd", round), wide.to_bits());
            answers.insert(("pairadd", round), pair.to_bits());
        }
    } else if suite == "migration" {
        for round in -2..11 {
            let seed = round + 23;
            answers.insert(("zero", round), (seed as f64).to_bits());
            answers.insert(("nul", round), ((seed + n) as f64).to_bits());
        }
    }
    for (mode, program) in [
        ("vm", p),
        ("jit", q),
        #[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
        ("aot", super::aot(&vm, &b)?),
    ] {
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
                    } else if suite.is_empty() && matches!(case, "sinval" | "asinval" | "powival") {
                        // Offline Std calls and the generic powi control
                        // retain the checked provider, including in a wrapper.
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
                if case == "asinval" {
                    assert!(v.is_finite(), "{mode} {name} round {round}");
                }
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
                    actor.borrow(&value)? == expected,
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
