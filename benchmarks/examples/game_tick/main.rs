//! State, execution and cold installation for the matched game tick.
mod rust;

use kagari::{Engine, Executable, HostType, Result, Runtime};
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use std::{env, time::Instant};

// Use the same thread-local counter as the separate Host interop binary.
#[cfg(feature = "diagnostics")]
#[path = "../../src/diagnostics/allocations.rs"]
mod allocations;

#[cfg(feature = "diagnostics")]
#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;

struct Work {
    actors: usize,
    players: i32,
    ticks: usize,
    seed: i32,
    observe: bool,
}

#[derive(Default, HostType)]
struct Feed {
    #[kagari(skip)]
    seed: i32,
    #[kagari(skip)]
    reads: i32,
    #[kagari(skip)]
    commits: i32,
    #[kagari(skip)]
    last: i32,
}

impl Feed {
    fn read(&mut self) -> i32 {
        let pulse = (self.seed + self.reads * 7 + self.last) % 113;
        self.reads += 1;
        pulse
    }

    fn commit(&mut self, points: i32) -> i32 {
        self.last = points;
        self.commits += 1;
        points
    }
}

impl Work {
    fn actors<T>(&self, mut create: impl FnMut(i32, i32) -> T) -> Vec<(Feed, T)> {
        let start = Instant::now();
        let actors = (0..self.actors)
            .map(|id| {
                let seed = self.seed + id as i32 * 31;
                let feed = Feed {
                    seed,
                    ..Feed::default()
                };
                (feed, create(self.players, seed))
            })
            .collect();
        eprintln!("actors_ns,{}", start.elapsed().as_nanos());
        actors
    }

    // Retain every score, including warmup, until the final state is available.
    fn drive<T>(&self, actors: &mut [(Feed, T)], mut tick: impl FnMut(&mut Feed, &mut T) -> i32) {
        let mut times = vec![0; self.ticks];
        let mut scores = vec![0; self.ticks * self.actors];
        let run = || {
            for (ns, values) in times.iter_mut().zip(scores.chunks_exact_mut(self.actors)) {
                let start = Instant::now();
                for ((feed, actor), value) in actors.iter_mut().zip(values) {
                    *value = tick(feed, actor);
                }
                *ns = start.elapsed().as_nanos();
            }
        };
        #[cfg(feature = "diagnostics")]
        {
            let (_, counts) = allocations::measure(run);
            eprintln!("requests,{}", counts.requests);
            eprintln!("requested_bytes,{}", counts.requested_bytes);
            eprintln!("net_bytes,{}", counts.net_bytes);
            eprintln!("peak_net_bytes,{}", counts.peak_net_bytes);
        }
        #[cfg(not(feature = "diagnostics"))]
        {
            let mut run = run;
            run();
        }
        for (feed, _) in actors.iter() {
            assert_eq!(
                (feed.reads, feed.commits),
                (self.ticks as i32, self.ticks as i32)
            );
        }
        println!("phase,id,ns,values");
        for (id, (ns, scores)) in times
            .iter()
            .zip(scores.chunks_exact(self.actors))
            .enumerate()
        {
            row("tick", id, *ns, scores.iter().copied());
        }
    }

    fn script(&self, mode: &str) -> Result<()> {
        let setup = Instant::now();
        let builder = Engine::builder().module("game", |m| {
            m.host_type::<Feed>()?;
            m.value_type::<rust::Player>()?;
            m.method("Feed", "read", Feed::read)?;
            m.method("Feed", "commit", Feed::commit)
        })?;
        let engine = if mode == "vm" {
            builder
        } else {
            builder.with_jit()
        }
        .build()?;
        eprintln!("engine_ns,{}", setup.elapsed().as_nanos());
        let start = Instant::now();
        let bytes = engine.export_bytes(include_str!("world.kgr"))?;
        eprintln!("export_ns,{}", start.elapsed().as_nanos());
        eprintln!("kbc_bytes,{}", bytes.len());
        let start = Instant::now();
        let program = engine.load_bytes(&bytes)?;
        assert!(program.overflow_checks());
        let reset = program.bind::<(Vec<rust::Player>,), ()>("reset")?;
        let tick = program.bind::<(i32,), i32>("tick")?;
        let hosted = program.bind_scoped::<Feed, (), i32>("hosted")?;
        let state = program.bind::<(i32,), i32>("state")?;
        let prepare = |mut actor: Runtime, players, seed| {
            if mode == "issued" {
                // Revoke one scoped capability on the empty roster. The
                // measured scalar entry never receives another handle.
                let points = actor.scope_host(&hosted, &mut Feed::default(), ()).unwrap();
                assert_eq!(points, 0);
            }
            actor
                .call(reset, (rust::players(players, seed).collect(),))
                .unwrap();
            actor
        };
        let shared;
        let mut actors = if mode == "fixed" {
            eprintln!("load_bind_ns,{}", start.elapsed().as_nanos());
            self.actors(|players, seed| prepare(program.actor(), players, seed))
        } else {
            shared = program.into_shared();
            eprintln!("load_bind_ns,{}", start.elapsed().as_nanos());
            self.actors(|players, seed| prepare(shared.actor(), players, seed))
        };
        eprintln!("cancellation,{}", u8::from(EXECUTION_CANCELLATION));
        if self.observe {
            for (_, actor) in &mut actors {
                actor.start_backend_observation();
            }
        }
        let entries =
            |actors: &[(Feed, Runtime)]| actors.iter().map(|(_, a)| a.jit_entries()).sum::<u64>();
        let before = entries(&actors);
        if mode == "host" {
            self.drive(&mut actors, |feed, actor| {
                actor.scope_host(&hosted, feed, ()).unwrap()
            });
        } else {
            self.drive(&mut actors, |feed, actor| {
                let points = actor.call(tick, (feed.read(),)).unwrap();
                feed.commit(points)
            });
        }
        let started = entries(&actors) - before;
        eprintln!("jit_entries,{started}");
        if mode != "vm" {
            assert!(started >= (self.ticks * self.actors) as u64);
        }
        for (id, (_, actor)) in actors.iter_mut().enumerate() {
            if self.observe {
                let counts = actor.take_backend_observation().unwrap();
                assert_eq!(counts.aot, 0);
                assert_eq!(counts.interpreted == 0, mode != "vm");
                assert_eq!(counts.jit == 0, mode == "vm");
                eprintln!("jit_frames_{id},{}", counts.jit);
                eprintln!("vm_frames_{id},{}", counts.interpreted);
            }
            row(
                "state",
                id,
                0,
                (0..self.players).map(|slot| actor.call(state, (slot,)).unwrap()),
            );
        }
        Ok(())
    }
}

fn row(phase: &str, id: usize, ns: u128, values: impl Iterator<Item = i32>) {
    let values = values.map(|v| v.to_string()).collect::<Vec<_>>().join(" ");
    println!("{phase},{id},{ns},{values}");
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let mode = args
        .next()
        .expect("rust|fixed|jit|issued|host|vm ACTORS PLAYERS TICKS SEED [--observe]");
    let work = Work {
        actors: args.next().unwrap().parse().unwrap(),
        players: args.next().unwrap().parse().unwrap(),
        ticks: args.next().unwrap().parse().unwrap(),
        seed: args.next().unwrap().parse().unwrap(),
        observe: args.next().is_some_and(|flag| {
            assert_eq!(flag, "--observe");
            true
        }),
    };
    assert!(args.next().is_none());
    assert!((1..=8).contains(&work.actors) && (1..=4096).contains(&work.players));
    assert!((1..=1_000_000).contains(&work.ticks) && (0..=1_000_000).contains(&work.seed));
    match mode.as_str() {
        "rust" => {
            let mut actors = work.actors(|count, seed| {
                rust::players(count, seed)
                    .map(Box::new)
                    .collect::<Box<[_]>>()
            });
            work.drive(&mut actors, |feed, rows| {
                let pulse = feed.read();
                feed.commit(rust::tick(rows, pulse))
            });
            for (id, (_, rows)) in actors.iter().enumerate() {
                row("state", id, 0, rows.iter().map(|p| p.state()));
            }
            Ok(())
        }
        "vm" | "fixed" | "jit" | "issued" | "host" => work.script(&mode),
        _ => panic!("expected rust, fixed, jit, issued, host or vm"),
    }
}
