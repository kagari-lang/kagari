//! Actor-level GC controls. Keep compilation, setup, warmup, verification
//! and reload preparation outside the recorded execution intervals.
use kagari::{Engine, Executable, Runtime};
use std::{fs, hint::black_box, path::Path, time::Instant};

const GRAPH: &str = include_str!("../suites/gc/graph.kgr");

struct Run<'a> {
    backend: &'a str,
    frames: usize,
    warmups: usize,
    observe: bool,
    samples: Vec<(u128, u64)>,
}

impl Run<'_> {
    fn time(&mut self, frame: usize, action: impl FnOnce() -> u64) -> u64 {
        #[cfg(feature = "gc-stats")]
        eprintln!("FRAME,{frame},{}", self.warmups);
        let start = Instant::now();
        let answer = black_box(action());
        let ns = start.elapsed().as_nanos();
        if frame >= self.warmups {
            self.samples.push((ns, answer));
        }
        answer
    }

    fn begin(&self, actor: &mut Runtime) -> u64 {
        if self.observe {
            actor.start_backend_observation();
        }
        actor.jit_entries()
    }

    fn route(&self, actor: &mut Runtime, initial: u64) {
        let entries = actor.jit_entries() - initial;
        eprintln!("JIT_ENTRIES,{entries}");
        match self.backend {
            "vm" => assert_eq!(entries, 0),
            "jit" => assert!(entries >= (self.warmups + self.frames) as u64),
            _ => assert_ne!(entries, 0),
        }
        if self.observe {
            let counts = actor.take_backend_observation().unwrap();
            eprintln!("ROUTE,{},{},{}", counts.interpreted, counts.jit, counts.aot);
            assert_eq!(counts.aot, 0);
            if self.backend == "jit" {
                assert!(counts.jit >= (self.warmups + self.frames) as u64);
                assert_eq!(counts.interpreted, 0);
            }
        }
    }

    fn graph(&mut self, engine: Engine, case: &str, args: &[String]) {
        let [mib, width, count, artifact] = args else {
            panic!("expected MiB, ring or parent count, operations per frame and KBC");
        };
        let nodes = mib
            .parse::<u64>()
            .unwrap()
            .checked_mul(1024 * 1024)
            .unwrap()
            / 24;
        let width = width.parse::<u64>().unwrap();
        let count = count.parse::<u64>().unwrap();
        let changes = case == "links";
        let drop_graph = case == "drop";
        assert!(width > 0 && count > 0 && (case == "graph" || nodes > 0));
        let start = Instant::now();
        let path = Path::new(artifact);
        if !path.exists() {
            fs::write(path, engine.export_bytes(GRAPH).unwrap()).unwrap();
        }
        let program = engine.load_bytes(&fs::read(path).unwrap()).unwrap();
        assert!(program.overflow_checks());
        let setup = program.bind::<(u64, u64, u64), ()>("setup").unwrap();
        let churn = program.bind::<(u64, u64), u64>("churn").unwrap();
        let mutate = program.bind::<(u64, u64), u64>("mutate").unwrap();
        let check = program.bind::<(u64, u64), bool>("check").unwrap();
        let mut actor = program.actor();
        eprintln!("INSTALL_NS,{}", start.elapsed().as_nanos());
        let start = Instant::now();
        let (ring, links) = if changes || drop_graph {
            (1, width)
        } else {
            (width, 0)
        };
        actor.call(setup, (nodes, ring, links)).unwrap();
        // Cross at least one collection boundary with every parent rooted,
        // so all parents are old before their links change.
        let primer = if links != 0 {
            4 * (nodes + links) + 65_536
        } else {
            0
        };
        if links != 0 {
            assert_eq!(actor.call(churn, (0, primer)).unwrap(), primer - 1);
        }
        if drop_graph {
            assert_eq!(actor.call(mutate, (0, links)).unwrap(), (links - 1) % nodes);
            assert!(actor.call(check, (primer, links)).unwrap());
        }
        eprintln!("SETUP_NS,{}", start.elapsed().as_nanos());
        let action = if changes { mutate } else { churn };
        let initial = self.begin(&mut actor);
        let mut written = 0;
        for frame in 0..self.warmups + self.frames {
            let answer = self.time(frame, || {
                if drop_graph && frame == 0 {
                    // Release all three roots inside the first measured frame.
                    actor.call(setup, (0, 1, 0)).unwrap();
                }
                actor.call(action, (written, count)).unwrap()
            });
            written += count;
            let last = written - 1;
            assert_eq!(answer, if changes { last % nodes } else { last });
        }
        self.route(&mut actor, initial);
        let totals = if changes {
            (primer, written)
        } else {
            (written, 0)
        };
        assert!(
            actor.call(check, totals).unwrap(),
            "final graph, ring and aliases"
        );
    }

    fn arena(&mut self, engine: Engine, args: &[String]) {
        let [actors, players, interval, source] = args else {
            panic!(
                "arena expects actors, players per actor, reload interval (0 disables) and source"
            );
        };
        let source = fs::read_to_string(source).unwrap();
        let actors = actors.parse::<usize>().unwrap();
        let players = players.parse::<u64>().unwrap();
        let interval = interval.parse::<usize>().unwrap();
        assert!(actors > 0 && players > 0);
        let start = Instant::now();
        let program = engine.compile(&source).unwrap().into_shared();
        assert!(program.overflow_checks());
        let reset = program.bind::<(u64, i32), i32>("reset").unwrap();
        let tick = program.bind::<(i32,), i32>("tick").unwrap();
        eprintln!("INSTALL_NS,{}", start.elapsed().as_nanos());
        let start = Instant::now();
        let mut worlds = Vec::new();
        let mut expected = Vec::new();
        for id in 0..actors {
            let seed = 31 * id as i32;
            let mut actor = program.actor();
            assert_eq!(actor.call(reset, (players, seed)).unwrap(), 14);
            let initial = self.begin(&mut actor);
            worlds.push((actor, 0, initial));
            expected.push(
                (0..players)
                    .map(|k| ((k as i32 + seed) % 101, 0))
                    .collect::<Vec<_>>(),
            );
        }
        eprintln!("SETUP_NS,{}", start.elapsed().as_nanos());
        let mut power = 7;
        for frame in 0..self.warmups + self.frames {
            if interval != 0
                && frame > self.warmups
                && (frame - self.warmups).is_multiple_of(interval)
            {
                power = if power == 7 { 19 } else { 7 };
                let text = source.replace("\n    7\n", &format!("\n    {power}\n"));
                let start = Instant::now();
                program.reload_source(&text).unwrap();
                eprintln!("RELOAD_NS,{frame},{}", start.elapsed().as_nanos());
            }
            let pulse = (frame % 113) as i32;
            self.time(frame, || {
                let mut sum = 0;
                for (actor, output, _) in &mut worlds {
                    *output = actor.call(tick, (pulse,)).unwrap();
                    sum += *output as u64;
                }
                sum
            });
            for ((_, output, _), rows) in worlds.iter().zip(&mut expected) {
                let mut score = 0;
                for (energy, damage) in rows {
                    *damage = (pulse + 7 + power + *energy + *damage) % 113;
                    *energy = (*energy + *damage) % 101;
                    score += *damage;
                }
                assert_eq!(*output, score, "actor score at frame {frame}");
            }
        }
        for (actor, _, initial) in &mut worlds {
            self.route(actor, *initial);
        }
    }
}

pub(super) fn run(args: &[String]) {
    let observe = args.last().is_some_and(|flag| flag == "--observe");
    let args = &args[..args.len() - usize::from(observe)];
    let [backend, case, frames, warmups, rest @ ..] = args else {
        panic!("gc BACKEND CASE FRAMES WARMUPS CASE_ARGS...");
    };
    let builder = Engine::builder().with_overflow_checks(true);
    let engine = match backend.as_str() {
        "jit" => builder.with_jit(),
        "tiered" => builder.with_tiered_jit(),
        "vm" => builder,
        _ => panic!("unknown GC backend"),
    }
    .build()
    .unwrap();
    let frames = frames.parse().unwrap();
    assert!(frames > 0);
    let mut run = Run {
        backend,
        observe,
        frames,
        warmups: warmups.parse().unwrap(),
        samples: Vec::with_capacity(frames),
    };
    match case.as_str() {
        "arena" => run.arena(engine, rest),
        "graph" | "links" | "drop" => run.graph(engine, case, rest),
        _ => panic!("unknown GC case"),
    }
    println!("frame,ns,checksum");
    for (frame, (ns, checksum)) in run.samples.iter().enumerate() {
        println!("{frame},{ns},{checksum}");
    }
}
