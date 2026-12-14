//! Admission and retirement of actor tasks parked on host completions.
use crate::{Options, benchmark_sdk, compile_artifact, verify_artifact};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{AsyncFunc, DriveStatus, FutureRoot, Runtime, ScalarCompletion, SharedProgram, Task},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use std::{hint::black_box, time::Instant};

#[cfg(feature = "diagnostics")]
use crate::diagnostics::allocations;

const SOURCE: &str = include_str!("../suites/matched/execution_controls.kgr");
const CASES: [(usize, &str); 4] = [(1, "tail"), (32, "tail"), (256, "forward"), (256, "random")];

struct Fixture {
    runtime: Runtime,
    hold: AsyncFunc<(FutureRoot<i32>,), i32>,
}

struct Parked {
    task: Task<i32>,
    input: ScalarCompletion<i32>,
}

impl Fixture {
    fn new(program: &SharedProgram) -> Self {
        Self {
            runtime: program.runtime(Default::default()),
            hold: program.bind_async("hold").unwrap(),
        }
    }

    fn park(&mut self, roots: &mut Vec<Option<Parked>>, population: usize) {
        assert!(roots.is_empty());
        let cancel = CancellationToken::default();
        for _ in 0..population {
            let (pending, input) = self.runtime.pending_scalar().unwrap();
            let task = self
                .runtime
                .submit_with_cancel(self.hold, (&pending,), &cancel)
                .unwrap();
            roots.push(Some(Parked { task, input }));
        }
        assert_eq!(self.runtime.drive_ready().unwrap(), DriveStatus::Waiting);
        assert!(
            roots
                .iter()
                .flatten()
                .all(|root| root.task.outcome().is_none())
        );
    }

    fn retire(&mut self, roots: &mut Vec<Option<Parked>>, order: &[usize], cancel: bool) -> i64 {
        let mut checksum = 0;
        let mut status = DriveStatus::Idle;
        for &index in order {
            let Parked { task, input } = roots[index].take().unwrap();
            if cancel {
                task.cancel();
            } else {
                assert!(input.complete(index as i32 + 1).unwrap());
            }
            status = self.runtime.drive_ready().unwrap();
            let outcome = task.outcome().expect("terminal control outcome");
            if cancel {
                assert_eq!(
                    outcome.result().unwrap_err().kind(),
                    RuntimeErrorKind::Cancelled
                );
                checksum += 1;
            } else {
                let expected = (index as i32 + 1) * 8;
                assert_eq!(outcome.result().unwrap(), expected);
                checksum += i64::from(expected);
            }
        }
        roots.clear();
        assert_eq!(status, DriveStatus::Idle);
        checksum
    }
}

fn release_order(population: usize, order: &str) -> Vec<usize> {
    let mut indices: Vec<_> = (0..population).collect();
    match order {
        "tail" => indices.reverse(),
        "random" => {
            let mut state = 0x4b41_4741_5249_u64;
            for index in (1..population).rev() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                indices.swap(index, (state % (index + 1) as u64) as usize);
            }
        }
        "forward" => {}
        _ => panic!("unknown release order"),
    }
    indices
}

pub(super) fn run(options: &Options) {
    let (sdk, engine) = benchmark_sdk();
    let cancel = CancellationToken::default();
    let bytes = compile_artifact(
        &sdk,
        SourceFile::new("execution-controls.kgr", SOURCE),
        options.overflow_checks,
        &cancel,
    );
    let verified = verify_artifact(&bytes, &cancel);
    let program = engine.link(verified, &cancel).unwrap().into_shared();
    let mut fixture = Fixture::new(&program);
    for (population, order) in CASES {
        for cancel in [false, true] {
            let indices = release_order(population, order);
            let mode = if cancel { "cancel" } else { "complete" };
            let name = format!("roots_{population}_{order}_{mode}");
            #[cfg(feature = "diagnostics")]
            if options.diagnostics {
                for _ in 0..3 {
                    count(&program, population, &indices, cancel, &name);
                }
                continue;
            }
            let mut roots = Vec::with_capacity(population);
            for sample in 0..options.warmups + options.samples {
                let start = Instant::now();
                fixture.park(&mut roots, population);
                let admission = start.elapsed().as_nanos();
                let start = Instant::now();
                let checksum = fixture.retire(&mut roots, &indices, cancel);
                let retirement = start.elapsed().as_nanos();
                if sample >= options.warmups {
                    let sample = sample - options.warmups;
                    println!("admit,{name},kagari_vm,{population},1,{sample},{admission},0");
                    println!(
                        "retire,{name},kagari_vm,{population},1,{sample},{retirement},{checksum}"
                    );
                }
                black_box(&fixture);
            }
        }
    }
}

#[cfg(feature = "diagnostics")]
fn count(program: &SharedProgram, population: usize, order: &[usize], cancel: bool, name: &str) {
    let mut fixture = Fixture::new(program);
    let mut roots = Vec::with_capacity(population);
    fixture.park(&mut roots, population);
    fixture.retire(&mut roots, order, cancel);
    let (_, admit) = allocations::measure(|| fixture.park(&mut roots, population));
    let (_, retire) = allocations::measure(|| fixture.retire(&mut roots, order, cancel));
    println!("ROOT_COUNTS,{name},admit={admit:?},retire={retire:?}");
}
