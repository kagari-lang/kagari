//! Actor-level GC controls. Keep compilation, setup, warmup, verification
//! and reload preparation outside the recorded execution intervals.
use kagari::{Engine, JitMode, Program, Runtime, RuntimeLimits, advanced::CancellationToken};
use std::{collections::VecDeque, fs, hint::black_box, path::Path, time::Instant};

const GRAPH: &str = include_str!("../suites/gc/graph.kgr");

const PRESSURE: &str = concat!(
    include_str!("../suites/gc/graph.kgr"),
    "\n",
    include_str!("../suites/gc/pressure.kgr")
);

fn install(engine: Engine, source: &str, artifact: &str) -> Program {
    let path = Path::new(artifact);
    if !path.exists() {
        fs::write(path, engine.export_bytes(source).unwrap()).unwrap();
    }
    let program = engine.load_bytes(&fs::read(path).unwrap()).unwrap();
    assert!(program.overflow_checks());
    program
}

struct Run<'a> {
    limits: RuntimeLimits,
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
        let changes = matches!(case, "links" | "writes");
        let drop_graph = case == "drop";
        assert!(width > 0 && count > 0 && (case == "graph" || nodes > 0));
        let start = Instant::now();
        let (source, action, verify) = match case {
            "buffer" => (PRESSURE, "replace", "check_buffer"),
            "fanout" => (PRESSURE, "churn", "check_links"),
            "writes" => (PRESSURE, "rewrite", "check"),
            "links" => (GRAPH, "mutate", "check"),
            _ => (GRAPH, "churn", "check"),
        };
        let program = install(engine, source, artifact);
        let setup = program.bind::<(u64, u64, u64), ()>("setup").unwrap();
        let action = program.bind::<(u64, u64), u64>(action).unwrap();
        let check = program.bind::<(u64, u64), bool>(verify).unwrap();
        let mut actor = program.actor_with_limits(self.limits);
        eprintln!("INSTALL_NS,{}", start.elapsed().as_nanos());
        let start = Instant::now();
        let shape = match case {
            "links" | "writes" | "drop" => (nodes, 1, width),
            "fanout" => (1, width, nodes),
            _ => (nodes, width, 0),
        };
        actor.call(setup, shape).unwrap();
        // Cross a collection boundary with parents rooted before mutating them.
        let mut primer = 0;
        if changes || drop_graph {
            let churn = program.bind::<(u64, u64), u64>("churn").unwrap();
            primer = 4 * (nodes + width) + 65_536;
            assert_eq!(actor.call(churn, (0, primer)).unwrap(), primer - 1);
        }
        if drop_graph {
            let mutate = program.bind::<(u64, u64), u64>("mutate").unwrap();
            assert_eq!(actor.call(mutate, (0, width)).unwrap(), (width - 1) % nodes);
            assert!(actor.call(check, (primer, width)).unwrap());
        }
        eprintln!("SETUP_NS,{}", start.elapsed().as_nanos());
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
        let totals = match case {
            "links" => (primer, written),
            "writes" => (written, written),
            "fanout" => (written, nodes),
            "buffer" => (written, count),
            _ => (written, 0),
        };
        assert!(
            actor.call(check, totals).unwrap(),
            "final graph, ring and aliases"
        );
    }

    fn roots(&mut self, engine: Engine, args: &[String]) {
        let [width, count, bytes, artifact] = args else {
            panic!("expected retained roots, replacements per frame, string bytes and KBC");
        };
        assert_eq!(self.backend, "vm", "Host allocation never enters script");
        let width = width.parse::<usize>().unwrap();
        let count = count.parse::<usize>().unwrap();
        let bytes = bytes.parse::<usize>().unwrap();
        assert!(width > 0 && count > 0 && bytes > 0);
        let start = Instant::now();
        let mut actor = install(engine, GRAPH, artifact).actor_with_limits(self.limits);
        eprintln!("INSTALL_NS,{}", start.elapsed().as_nanos());
        let start = Instant::now();
        let cancel = CancellationToken::default();
        let texts = ["a", "B", "1"].map(|c| c.repeat(bytes));
        let mut roots = VecDeque::with_capacity(width);
        eprintln!("SETUP_NS,{}", start.elapsed().as_nanos());
        let initial = self.begin(&mut actor);
        for frame in 0..self.warmups + self.frames {
            let first = frame.checked_mul(count).unwrap();
            let end = first.checked_add(count).unwrap();
            self.time(frame, || {
                for n in first..end {
                    if roots.len() == width {
                        // Drop before replacing. The next poll sees the exact root set.
                        drop(roots.pop_front().unwrap());
                    }
                    roots.push_back(
                        actor
                            .root_string_with_cancel(&texts[n % 3], &cancel)
                            .unwrap(),
                    );
                }
                end as u64
            });
            assert_eq!(
                actor.borrow(roots.front().unwrap()).unwrap(),
                texts[(end - roots.len()) % 3]
            );
        }
        self.route(&mut actor, initial);
        let end = (self.warmups + self.frames) * count;
        for (i, root) in roots.iter().enumerate() {
            assert_eq!(
                actor.borrow(root).unwrap(),
                texts[(end - roots.len() + i) % 3]
            );
        }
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
        let program = engine.compile(&source).unwrap();
        assert!(program.overflow_checks());
        let reset = program.bind::<(u64, i32), i32>("reset").unwrap();
        let tick = program.bind::<(i32,), i32>("tick").unwrap();
        eprintln!("INSTALL_NS,{}", start.elapsed().as_nanos());
        let start = Instant::now();
        let mut worlds = Vec::new();
        let mut expected = Vec::new();
        for id in 0..actors {
            let seed = 31 * id as i32;
            let mut actor = program.actor_with_limits(self.limits);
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
        "jit" => builder.with_jit(JitMode::Eager),
        "tiered" => builder.with_jit(JitMode::Tiered),
        "vm" => builder,
        _ => panic!("unknown GC backend"),
    }
    .build()
    .unwrap();
    let frames = frames.parse().unwrap();
    assert!(frames > 0);
    let mut limits = RuntimeLimits::default();
    let rest = match rest {
        [params @ .., flag, bytes] if flag == "--heap-bytes" => {
            limits.max_heap_bytes = bytes.parse().unwrap();
            params
        }
        other => other,
    };
    let mut run = Run {
        limits,
        backend,
        observe,
        frames,
        warmups: warmups.parse().unwrap(),
        samples: Vec::with_capacity(frames),
    };
    match case.as_str() {
        "arena" => run.arena(engine, rest),
        "roots" => run.roots(engine, rest),
        "graph" | "links" | "drop" | "buffer" | "fanout" | "writes" => {
            run.graph(engine, case, rest)
        }
        _ => panic!("unknown GC case"),
    }
    println!("frame,ns,checksum");
    for (frame, (ns, checksum)) in run.samples.iter().enumerate() {
        println!("{frame},{ns},{checksum}");
    }
}
