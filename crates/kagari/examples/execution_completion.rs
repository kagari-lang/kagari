//! Manual Compact task timing with explicit suspension before and after the body.
use kagari::engine::source::{SourceSession, prepare};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{
    compact::{AsyncFunc, DriveStatus, FutureRoot, Runtime, ScalarCompletion, Task},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use std::{env, hint::black_box, time::Instant};

const SOURCE: &str = r#"pub async fn hold(input: Future<i32>, finish: Future<()>) -> i32 {
    val n = input.await;
    var sum = 0;
    var i = 0;
    while i < 8 {
        sum += n;
        i += 1;
    }
    finish.await;
    sum
}
"#;
const POPULATION: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    ResumeToTerminal,
    BodyToSecondAwait,
    ResumeAfterSecondAwait,
    CancelParked,
}

impl Route {
    fn name(self) -> &'static str {
        match self {
            Self::ResumeToTerminal => "resume_to_terminal",
            Self::BodyToSecondAwait => "body_to_second_await",
            Self::ResumeAfterSecondAwait => "resume_after_second_await",
            Self::CancelParked => "cancel_parked",
        }
    }
}

struct Parked {
    input: ScalarCompletion<i32>,
    finish: ScalarCompletion<()>,
    task: Task<i32>,
}

struct Fixture {
    runtime: Runtime,
    hold: AsyncFunc<(FutureRoot<i32>, FutureRoot<()>), i32>,
    cancel: CancellationToken,
}

impl Fixture {
    fn new() -> Self {
        let cancel = CancellationToken::default();
        let source = SourceSession::standard(None, &cancel).unwrap();
        let checked = source
            .compile_source(SourceFile::new("completion.kgr", SOURCE))
            .unwrap();
        let verified = prepare(&checked, &Default::default()).unwrap();
        let engine = portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine();
        let program = engine.link(verified, &cancel).unwrap();
        Self {
            runtime: program.runtime(Default::default()),
            hold: program.bind_async("hold").unwrap(),
            cancel,
        }
    }

    fn park(&mut self, roots: &mut Vec<Parked>) {
        assert!(roots.is_empty());
        for _ in 0..POPULATION {
            let (input_root, input) = self.runtime.pending_scalar().unwrap();
            let (finish_root, finish) = self.runtime.pending_scalar().unwrap();
            let task = self
                .runtime
                .submit_with_cancel(self.hold, (&input_root, &finish_root), &self.cancel)
                .unwrap();
            roots.push(Parked {
                input,
                finish,
                task,
            });
        }
        self.assert_suspended(roots);
    }

    fn assert_suspended(&mut self, roots: &[Parked]) {
        assert_eq!(self.runtime.drive_ready().unwrap(), DriveStatus::Waiting);
        assert!(roots.iter().all(|root| root.task.outcome().is_none()));
    }

    fn cycle(&mut self, roots: &mut Vec<Parked>, route: Route) -> (u128, u128, i64) {
        self.park(roots);
        if route == Route::ResumeAfterSecondAwait {
            supply_input(roots);
            self.assert_suspended(roots);
        }
        let start = Instant::now();
        match route {
            Route::ResumeToTerminal => {
                supply_input(roots);
                supply_finish(roots);
            }
            Route::BodyToSecondAwait => supply_input(roots),
            Route::ResumeAfterSecondAwait => supply_finish(roots),
            Route::CancelParked => roots.iter().rev().for_each(|root| root.task.cancel()),
        }
        let signal = start.elapsed().as_nanos();

        let start = Instant::now();
        let status = self.runtime.drive_ready().unwrap();
        let drive = start.elapsed().as_nanos();
        if route == Route::BodyToSecondAwait {
            assert_eq!(status, DriveStatus::Waiting);
            assert!(roots.iter().all(|root| root.task.outcome().is_none()));
            supply_finish(roots);
            assert_eq!(self.runtime.drive_ready().unwrap(), DriveStatus::Idle);
        } else {
            assert_eq!(status, DriveStatus::Idle);
        }
        let checksum = roots
            .drain(..)
            .enumerate()
            .map(|(index, root)| {
                let outcome = root.task.outcome().expect("terminal task");
                if route == Route::CancelParked {
                    assert_eq!(
                        outcome.result().unwrap_err().kind(),
                        RuntimeErrorKind::Cancelled
                    );
                    1
                } else {
                    let expected = (index as i32 + 1) * 8;
                    assert_eq!(outcome.result().unwrap(), expected);
                    i64::from(expected)
                }
            })
            .sum();
        (signal, drive, checksum)
    }
}

fn supply_input(roots: &[Parked]) {
    for (index, root) in roots.iter().enumerate().rev() {
        assert!(root.input.complete(index as i32 + 1).unwrap());
    }
}

fn supply_finish(roots: &[Parked]) {
    for root in roots.iter().rev() {
        assert!(root.finish.complete(()).unwrap());
    }
}

fn main() {
    let mut reverse = false;
    let mut batch = 16;
    let mut arguments = env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--reverse" => reverse = true,
            "--batch" => {
                batch = match arguments.next().as_deref() {
                    Some("1") => 1,
                    Some("16") => 16,
                    _ => panic!("expected --batch 1 or --batch 16"),
                };
            }
            _ => panic!("expected optional --reverse and --batch 1|16"),
        }
    }
    println!("phase,route,population,batch,sample,ns,checksum");
    let mut fixture = Fixture::new();
    let mut routes = [
        Route::ResumeToTerminal,
        Route::BodyToSecondAwait,
        Route::ResumeAfterSecondAwait,
        Route::CancelParked,
    ];
    if reverse {
        routes.reverse();
    }
    let mut roots = Vec::with_capacity(POPULATION);
    for route in routes {
        for _ in 0..3 {
            black_box(fixture.cycle(&mut roots, route));
        }
        let name = route.name();
        for sample in 0..11 {
            let mut signal = 0;
            let mut drive = 0;
            let mut checksum = 0;
            for _ in 0..batch {
                let result = fixture.cycle(&mut roots, route);
                signal += result.0;
                drive += result.1;
                checksum += result.2;
            }
            println!("host_signal,{name},{POPULATION},{batch},{sample},{signal},0");
            println!("actor_drive,{name},{POPULATION},{batch},{sample},{drive},{checksum}");
        }
    }
}
