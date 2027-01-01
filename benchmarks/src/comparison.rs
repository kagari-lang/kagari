//! One frame probe per route, followed by unobserved timing or private entry counts.
pub(super) mod aot;

use std::{fmt::Display, hint::black_box, time::Instant};

use kagari::{JitMode, engine::with_jit};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, jit::COUNT_PRIVATE_ENTRIES};
use kagari_runtime::compact::{
    Engine, Program, Runtime, RuntimeLimits, TypedFunc, jit::BackendCounts,
};

use crate::{Options, run_entry, verify_artifact};

#[derive(Clone, Copy)]
pub(super) struct Report<'a> {
    pub name: &'a str,
    pub size: i32,
}

impl Report<'_> {
    fn emit(
        self,
        phase: &str,
        engine: &str,
        batch: usize,
        sample: usize,
        ns: u128,
        checksum: impl Display,
    ) {
        let Self { name, size } = self;
        println!("{phase},{name},{engine},{size},{batch},{sample},{ns},{checksum}");
    }

    fn metric(self, phase: &str, backend: Backend, value: impl Display) {
        self.emit(phase, backend.label(), 1, 0, 0, value);
    }

    fn setup<T>(self, phase: &str, backend: Backend, action: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = action();
        self.emit(phase, backend.label(), 1, 0, start.elapsed().as_nanos(), 0);
        result
    }
}

#[derive(Clone, Copy)]
pub(super) enum Backend {
    Interpreter,
    Jit,
    Aot,
    Lua,
}

impl Backend {
    fn label(self) -> &'static str {
        match self {
            Self::Interpreter => "kagari_vm",
            Self::Jit => "kagari_jit",
            Self::Aot => "kagari_aot",
            Self::Lua => "lua54",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Entry<'a> {
    Main,
    Named(&'a str),
}

impl Entry<'_> {
    fn bind(self, program: &Program) -> Option<TypedFunc<(), i32>> {
        match self {
            Self::Main => None,
            Self::Named(name) => Some(program.bind(name).expect("benchmark named export")),
        }
    }
}

fn invoke(
    runtime: &mut Runtime,
    function: Option<TypedFunc<(), i32>>,
    cancel: &CancellationToken,
) -> i32 {
    match function {
        Some(function) => runtime
            .call_with_cancel(function, (), cancel)
            .expect("Kagari named execution"),
        None => run_entry(runtime, cancel),
    }
}

pub(super) struct Case<'a> {
    pub report: Report<'a>,
    pub batch: usize,
    pub expected: i32,
}

impl Case<'_> {
    fn verify(&self, backend: Backend, value: i64, batch: usize) {
        assert_eq!(
            value,
            i64::from(self.expected) * batch as i64,
            "{} {}",
            self.report.name,
            backend.label(),
        );
    }

    fn sample(&self, backend: Backend, sample: usize, mut action: impl FnMut() -> i32) {
        let mut sum = 0_i64;
        let start = (!COUNT_PRIVATE_ENTRIES).then(Instant::now);
        for _ in 0..self.batch {
            sum += i64::from(black_box(action()));
        }
        let (phase, elapsed) = match start {
            Some(start) => ("execute", start.elapsed().as_nanos()),
            None => ("entry_check", 0),
        };

        self.verify(backend, sum, self.batch);
        self.report
            .emit(phase, backend.label(), self.batch, sample, elapsed, sum);
    }

    pub(super) fn observe(&self, backend: Backend, counts: BackendCounts) -> bool {
        self.report
            .metric("execution_frames_interpreted", backend, counts.interpreted);
        self.report
            .metric("execution_frames_jit", backend, counts.jit);
        self.report
            .metric("execution_frames_aot", backend, counts.aot);
        let (native, unexpected) = match backend {
            Backend::Interpreter => {
                assert!(counts.interpreted > 0 && counts.jit == 0 && counts.aot == 0);
                return true;
            }
            Backend::Jit => (counts.jit, counts.aot),
            Backend::Aot => (counts.aot, counts.jit),
            Backend::Lua => unreachable!("Lua is an independent oracle"),
        };
        assert_eq!(
            unexpected,
            0,
            "{} {} observed the wrong backend",
            self.report.name,
            backend.label()
        );
        let status = if native == 0 {
            self.report.metric("native_unsupported_probe", backend, 0);
            "unsupported"
        } else if counts.interpreted != 0 {
            "mixed"
        } else {
            "full-native"
        };
        eprintln!("{} {}: {status}", self.report.name, backend.label());
        native != 0
    }
}

pub(super) struct Comparison<'a> {
    interpreter: &'a Program,
    jit: Program,
    aot: Option<aot::Deployment>,
    aot_requested: bool,
    limits: RuntimeLimits,
    cancel: &'a CancellationToken,
}

impl<'a> Comparison<'a> {
    pub(super) fn prepare(
        interpreter: &'a Program,
        engine: Engine,
        artifact: &[u8],
        report: Report<'_>,
        limits: RuntimeLimits,
        cancel: &'a CancellationToken,
        aot_requested: bool,
    ) -> Self {
        let aot = if aot_requested {
            aot::prepare(&engine, artifact, report, cancel)
        } else {
            None
        };
        // AOT and interpreter link before JIT configuration consumes the same engine.
        let engine = report.setup("native_backend_init", Backend::Jit, || {
            with_jit(engine, JitMode::Eager).expect("initialize JIT backend")
        });
        let verified = verify_artifact(artifact, cancel);
        let jit = report.setup("native_prepare", Backend::Jit, || {
            engine.link(verified, cancel).expect("prepare JIT program")
        });
        // Compiled body text for the whole linked image, not per export, DLL size or RSS.
        report.metric(
            "code_bytes",
            Backend::Interpreter,
            interpreter.native_code_bytes(),
        );
        report.metric("code_bytes", Backend::Jit, jit.native_code_bytes());
        if aot_requested {
            let bytes = aot
                .as_ref()
                .map_or(0, |deployment| deployment.program.native_code_bytes());
            report.metric("code_bytes", Backend::Aot, bytes);
        }
        Self {
            interpreter,
            jit,
            aot,
            aot_requested,
            limits,
            cancel,
        }
    }

    fn probe(
        &self,
        case: &Case<'_>,
        backend: Backend,
        program: &Program,
        entry: Entry<'_>,
    ) -> bool {
        let mut actor = program.runtime(self.limits);
        let function = entry.bind(program);
        actor.start_backend_observation();
        let value = invoke(&mut actor, function, self.cancel);
        let counts = actor
            .take_backend_observation()
            .expect("backend observation enabled");
        case.verify(backend, value.into(), 1);
        assert!(
            counts.interpreted != 0 || counts.jit != 0 || counts.aot != 0,
            "{} {} entered no script frames",
            case.report.name,
            backend.label()
        );
        case.observe(backend, counts)
    }

    pub(super) fn measure(
        &self,
        options: &Options,
        case: Case<'_>,
        entry: Entry<'_>,
        interpreter: &mut Runtime,
        mut lua: impl FnMut() -> i32,
    ) {
        self.probe(&case, Backend::Interpreter, self.interpreter, entry);
        let mut backends = vec![Backend::Interpreter, Backend::Lua];
        let jit = self
            .probe(&case, Backend::Jit, &self.jit, entry)
            .then_some(&self.jit);
        if jit.is_some() {
            backends.push(Backend::Jit);
        }
        let aot = match &self.aot {
            Some(deployment) => {
                let program = &deployment.program;
                self.probe(&case, Backend::Aot, program, entry)
                    .then_some(program)
            }
            None => {
                if self.aot_requested {
                    case.observe(Backend::Aot, BackendCounts::default());
                }
                None
            }
        };
        if aot.is_some() {
            backends.push(Backend::Aot);
        }

        let make_timing_actor =
            |program: &Program| (program.runtime(self.limits), entry.bind(program));
        let mut jit_actor = jit.map(make_timing_actor);
        #[cfg(feature = "jit-dump")]
        if let Some((actor, function)) = &mut jit_actor {
            // Let the first entry establish Scratch capacity before
            // checking the warmed direct-call path without observation.
            let value = invoke(actor, *function, self.cancel);
            case.verify(Backend::Jit, value.into(), 1);
        }
        let entries = |state: &Option<(Runtime, _)>| {
            state.as_ref().map_or(0, |(actor, _)| actor.jit_entries())
        };
        let initial_entries = entries(&jit_actor);
        let mut aot_actor = aot.map(make_timing_actor);
        let cancel = self.cancel;
        let vm_function = entry.bind(self.interpreter);
        let mut vm = || invoke(interpreter, vm_function, cancel);
        let native = |state: &mut Option<(Runtime, _)>| {
            let (actor, function) = state.as_mut().expect("prepared native actor");
            invoke(actor, *function, cancel)
        };
        for _ in 0..options.warmups {
            for &backend in &backends {
                let value = match backend {
                    Backend::Interpreter => vm(),
                    Backend::Jit => native(&mut jit_actor),
                    Backend::Aot => native(&mut aot_actor),
                    Backend::Lua => lua(),
                };
                case.verify(backend, value.into(), 1);
            }
        }
        // The first unobserved invocation can still grow Scratch and
        // take a different call route from every measured invocation.
        let after_warmup = entries(&jit_actor);
        for sample in 0..options.samples {
            let len = backends.len();
            for slot in 0..len {
                let index = if options.reverse {
                    len - 1 - slot
                } else {
                    slot
                };
                let backend = backends[(index + sample % len) % len];
                match backend {
                    Backend::Interpreter => case.sample(backend, sample, &mut vm),
                    Backend::Jit => case.sample(backend, sample, || native(&mut jit_actor)),
                    Backend::Aot => case.sample(backend, sample, || native(&mut aot_actor)),
                    Backend::Lua => case.sample(backend, sample, &mut lua),
                }
            }
        }
        // Only the separate diagnostic build counts private machine calls.
        if options.fixture_evidence && jit_actor.is_some() {
            let scope = if COUNT_PRIVATE_ENTRIES {
                "physical"
            } else {
                "runtime"
            };
            eprintln!(
                "UNOBSERVED_JIT_ENTRIES,{},{scope},{EXECUTION_CANCELLATION},{},{},{},{}",
                case.report.name,
                options.warmups,
                after_warmup - initial_entries,
                options.samples * case.batch,
                entries(&jit_actor) - after_warmup,
            );
        }
    }
}
