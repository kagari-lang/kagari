//! Measure actor entry independently of candidate compilation and verification.

use std::{
    fmt::Write,
    sync::{
        Arc, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use kagari::engine::source::{SourceSession, prepare};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{SharedProgram, TypedFunc};
use kagari_source::source::SourceFile;

use super::{changes::Producer, engine};

const FILE: &str = "publication.kgr";
const SOURCE: &str = include_str!("publication.kgr");
const WARMUPS: usize = 2;
const SAMPLES: usize = 7;
const PASSES: i32 = 128;
const CHANNEL_TIMEOUT: Duration = Duration::from_secs(30);

struct Round {
    passes: i32,
    bonus: i32,
    time_calls: bool,
    start: Arc<OnceLock<Instant>>,
}

struct WorkerReport {
    finished: Instant,
    calls_ns: Vec<u128>,
}

struct Workers {
    requests: Vec<Sender<Round>>,
    ready: Receiver<()>,
    reports: Receiver<WorkerReport>,
    actors: usize,
}

struct Timing {
    elapsed_ns: u128,
    calls_ns: Vec<u128>,
}

impl Workers {
    fn drive(&self, passes: i32, bonus: i32, time_calls: bool) -> Timing {
        let start_gate = Arc::new(OnceLock::new());
        let dispatch = self.requests.iter().try_for_each(|request| {
            request.send(Round {
                passes,
                bonus,
                time_calls,
                start: start_gate.clone(),
            })
        });
        let ready = if dispatch.is_ok() {
            self.requests
                .iter()
                .try_for_each(|_| self.ready.recv_timeout(CHANNEL_TIMEOUT))
        } else {
            Ok(())
        };
        let start = Instant::now();
        start_gate.set(start).unwrap();
        assert!(dispatch.is_ok(), "actor worker closed before dispatch");
        ready.expect("actor workers ready to start");

        let mut finished = start;
        let mut calls_ns = Vec::with_capacity(if time_calls { self.actors } else { 0 });
        for _ in &self.requests {
            let report = self.reports.recv_timeout(CHANNEL_TIMEOUT).unwrap();
            finished = finished.max(report.finished);
            calls_ns.extend(report.calls_ns);
        }
        calls_ns.sort_unstable();
        Timing {
            elapsed_ns: finished.duration_since(start).as_nanos(),
            calls_ns,
        }
    }

    fn emit(
        &self,
        phase: &str,
        sample: usize,
        timing: Timing,
        operations: usize,
        publish_ns: u128,
    ) {
        let percentile = |n: usize| {
            timing
                .calls_ns
                .len()
                .checked_mul(n)
                .map(|rank| rank.div_ceil(100).saturating_sub(1))
                .and_then(|index| timing.calls_ns.get(index).copied())
                .unwrap_or(0)
        };
        println!(
            "{phase},{},{},{sample},{operations},{},{},{},{},{},{publish_ns}",
            self.actors,
            self.requests.len(),
            timing.elapsed_ns,
            percentile(50),
            percentile(95),
            percentile(99),
            percentile(100),
        );
    }
}

fn work(
    program: &SharedProgram,
    tick: TypedFunc<(), i32>,
    count: usize,
    requests: Receiver<Round>,
    ready: Sender<()>,
    reports: Sender<WorkerReport>,
) {
    let mut actors: Vec<_> = (0..count)
        .map(|_| program.runtime(Default::default()))
        .collect();
    let cancel = CancellationToken::default();
    let mut ticks = 0;
    for round in requests {
        let mut calls_ns = Vec::with_capacity(if round.time_calls { count } else { 0 });
        ready.send(()).unwrap();
        round.start.wait();
        for _ in 0..round.passes {
            ticks += 1;
            for actor in &mut actors {
                let start = round.time_calls.then(Instant::now);
                let result = actor.call_with_cancel(tick, (), &cancel).unwrap();
                if let Some(start) = start {
                    calls_ns.push(start.elapsed().as_nanos());
                }
                assert_eq!(result, ticks + round.bonus);
            }
        }
        let finished = Instant::now();
        reports.send(WorkerReport { finished, calls_ns }).unwrap();
    }
}

#[derive(Clone, Copy)]
struct Population {
    actors: usize,
    workers: usize,
}

fn measure(population: Population, check: bool) {
    let cancel = CancellationToken::default();
    let source = SourceSession::standard(None, &cancel).unwrap();
    let lowering = Default::default();
    let checked = source
        .compile_source(SourceFile::new(FILE, SOURCE))
        .unwrap();
    let program = engine(&cancel)
        .link(prepare(&checked, &lowering).unwrap(), &cancel)
        .unwrap()
        .into_shared();
    let producer = Producer::new(&checked, &cancel);
    let tick = program.bind::<(), i32>("tick").unwrap();
    if !check {
        println!(
            "phase,actors,workers,sample,operations,elapsed_ns,p50_ns,p95_ns,p99_ns,max_ns,publish_ns"
        );
    }
    thread::scope(|scope| {
        let (ready_tx, ready) = mpsc::channel();
        let (report_tx, reports) = mpsc::channel();
        let mut requests = Vec::with_capacity(population.workers);
        let per_worker = population.actors / population.workers;
        for _ in 0..population.workers {
            let (tx, rx) = mpsc::channel();
            requests.push(tx);
            let ready = ready_tx.clone();
            let reports = report_tx.clone();
            let program = &program;
            scope.spawn(move || work(program, tick, per_worker, rx, ready, reports));
        }
        drop(ready_tx);
        drop(report_tx);
        let workers = Workers {
            requests,
            ready,
            reports,
            actors: population.actors,
        };
        measure_entry(&workers, check);
        measure_reload(&workers, check, &program, &source, producer, &cancel);
    });
}

fn measure_entry(workers: &Workers, check: bool) {
    let (warmups, samples, passes) = if check {
        (0, 1, 2)
    } else {
        (WARMUPS, SAMPLES, PASSES)
    };
    for round in 0..warmups + samples {
        let timing = workers.drive(passes, 0, false);
        if check {
            println!("verified,steady,actors={}", workers.actors);
        } else if round >= warmups {
            workers.emit(
                "steady",
                round - warmups,
                timing,
                workers.actors * passes as usize,
                0,
            );
        }
    }
}

fn measure_reload(
    workers: &Workers,
    check: bool,
    program: &SharedProgram,
    source: &SourceSession,
    mut producer: Producer,
    cancel: &CancellationToken,
) {
    let (warmups, samples) = if check { (0, 1) } else { (WARMUPS, SAMPLES) };
    let mut added = String::new();
    let mut bonus = 0;
    for phase in ["reload_code", "reload_static"] {
        for round in 0..warmups + samples {
            bonus += 1;
            let expression = if phase == "reload_static" {
                let slot = format!("NEW_STATIC_{bonus}");
                writeln!(added, "static val {slot}: i32 = {bonus};").unwrap();
                slot
            } else {
                bonus.to_string()
            };
            let mut authored = SOURCE.replace("    0\n", &format!("    {expression}\n"));
            authored.push_str(&added);
            let input = source
                .analyze_source(SourceFile::new(FILE, authored), cancel)
                .unwrap();
            let (candidate, next) = producer.prepare(program, &input, cancel);
            let start = Instant::now();
            program.publish(candidate).unwrap();
            let publish_ns = start.elapsed().as_nanos();
            producer = next;
            let timing = workers.drive(1, bonus, true);
            if round >= warmups {
                assert_eq!(timing.calls_ns.len(), workers.actors);
                if check {
                    println!("verified,{phase},actors={}", workers.actors);
                } else {
                    workers.emit(phase, round - warmups, timing, workers.actors, publish_ns);
                }
            }
        }
    }
}

pub(super) fn run(args: &[String], check: bool) -> Result<(), &'static str> {
    let [actors, workers] = args else {
        return Err("expected --publication ACTORS WORKERS");
    };
    let actors: usize = actors.parse().map_err(|_| "invalid actor count")?;
    let workers = workers.parse().map_err(|_| "invalid worker count")?;
    if workers == 0 || actors < workers || !actors.is_multiple_of(workers) {
        return Err("actor count must be a positive multiple of worker count");
    }
    measure(Population { actors, workers }, check);
    Ok(())
}
