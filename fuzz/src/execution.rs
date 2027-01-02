//! Closed execution of verified products using bounded actors.

#[cfg(feature = "metamorphic_jit")]
use std::array;
use std::{num::NonZeroU64, sync::mpsc, thread, time::Duration};

use kagari::{
    JitMode,
    engine::{core_engine, with_jit, with_unoptimized_jit},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact, program::CompactProgram, verify::VerifiedCompactProgram,
};
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::compact::{
    Engine, EntryValue, ExecutionError, LinkError, Program, Runtime, RuntimeLimits,
    gc_stress::Schedule,
    jit::{InvocationEntry, InvocationWork, JitPreparationError, measure_invocation},
};
use serde_json::{Value, json};

use crate::compact;

pub const TIMEOUT_MS: u64 = 500;
const LIMITS: RuntimeLimits = RuntimeLimits {
    max_stack_bytes: 512 * 1024,
    max_heap_bytes: 8 * 1024 * 1024,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Vm,
    Jit,
    Unoptimized,
}

impl Route {
    pub fn label(self) -> &'static str {
        match self {
            Self::Vm => "vm",
            Self::Jit => "jit",
            Self::Unoptimized => "jit-unoptimized",
        }
    }

    fn apply(self, engine: Engine) -> Engine {
        match self {
            Self::Vm => engine,
            Self::Jit => with_jit(engine, JitMode::Eager)
                .expect("host Cranelift")
                .require_jit_entry(),
            Self::Unoptimized => with_unoptimized_jit(engine, JitMode::Eager)
                .expect("host Cranelift")
                .require_jit_entry(),
        }
    }

    fn engine(self, cancel: &CancellationToken) -> Engine {
        self.apply(core_engine(cancel).expect("closed Core/Alloc providers"))
    }
}

pub fn observation(stage: &str, route: &str, status: &str, contract: &str, detail: Value) -> Value {
    json!({"stage": stage, "route": route, "status": status, "contract": contract, "detail": detail})
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Return(Value),
    Fault {
        code: &'static str,
        message: String,
        location: Option<(u32, usize)>,
    },
}

impl Outcome {
    pub fn cancelled(&self) -> bool {
        matches!(
            self,
            Self::Fault {
                code: "KG_RUNTIME_CANCELLED",
                ..
            }
        )
    }

    pub(crate) fn comparable(&self) -> bool {
        !self.interrupted() && !matches!(self, Self::Return(value) if value["opaque"] == true)
    }

    fn interrupted(&self) -> bool {
        matches!(
            self,
            Self::Fault {
                code: "KG_RUNTIME_CANCELLED"
                    | "KG_RUNTIME_RESOURCE_LIMIT_EXCEEDED"
                    | "KG_RUNTIME_STACK_OVERFLOW"
                    | "KG_RUNTIME_ALLOCATION_FAILURE",
                ..
            }
        )
    }
}

fn value(value: &EntryValue) -> Value {
    if let Some(number) = value.scalar::<i32>() {
        return json!({"i32": number});
    }
    if let Some(number) = value.scalar::<i64>() {
        return json!({"i64": number});
    }
    if let Some(number) = value.scalar::<u64>() {
        return json!({"u64": number});
    }
    if let Some(number) = value.scalar::<f64>() {
        return json!({"f64-bits": number.to_bits()});
    }
    if let Some(boolean) = value.scalar::<bool>() {
        return json!({"bool": boolean});
    }
    if let Some(character) = value.scalar::<char>() {
        return json!({"char": character});
    }
    json!({"type": format!("{:?}", value.ty()), "opaque": value.scalar::<()>().is_none()})
}

fn fault(error: &ExecutionError) -> Outcome {
    Outcome::Fault {
        code: error.code(),
        message: error.to_string(),
        location: error
            .location()
            .map(|location| (location.body_index(), location.word_pc())),
    }
}

pub struct Run {
    pub outcome: Outcome,
    pub trace: Option<Vec<i64>>,
    pub events: Value,
    pub work: InvocationWork,
    pub actual_native: bool,
}

impl Run {
    pub fn equivalent(&self, other: &Self) -> bool {
        self.outcome == other.outcome && self.trace == other.trace
    }
}

pub fn link(
    product: VerifiedCompactProgram,
    route: Route,
    cancel: &CancellationToken,
) -> Result<Program, LinkError> {
    route.engine(cancel).link(product, cancel)
}

pub fn link_with_engine(
    engine: Engine,
    product: VerifiedCompactProgram,
    route: Route,
    cancel: &CancellationToken,
) -> Result<Program, LinkError> {
    route.apply(engine).link(product, cancel)
}

pub fn required_jit_ineligible(error: &LinkError) -> bool {
    matches!(
        error,
        LinkError::Jit(JitPreparationError::UnsupportedEntry(_))
    )
}

pub fn reseal(
    product: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    VerifiedCompactProgram::new(product.program().clone(), cancel)
        .expect("admit independent installation")
}

pub fn every_collection() -> Schedule {
    Schedule::Every(NonZeroU64::MIN)
}

/// Observe each stage of a standalone Compact replay in the supervisor's worker.
pub fn check_compact(data: &[u8], mut emit: impl FnMut(Value)) -> Option<Run> {
    replay_compact(data, true, &mut emit, |_| {})
}

/// Capture exact decoded instructions before admission or execution.
pub fn replay_compact(
    data: &[u8],
    watched: bool,
    mut emit: impl FnMut(Value),
    capture: impl FnOnce(&CompactProgram),
) -> Option<Run> {
    let cancel = CancellationToken::default();
    let product = compact::admit(
        data,
        &cancel,
        |stage, result, detail| emit(observation(stage, "wire", result, "compact", json!(detail))),
        capture,
    )?;
    run_compact(product, &cancel, watched, &mut emit)
}

/// Load an independently serialized artifact without the source frontend.
pub fn replay_stripped(data: &[u8], mut emit: impl FnMut(Value)) -> Run {
    let cancel = CancellationToken::default();
    emit(observation(
        "decode",
        "stripped",
        "started",
        "artifact",
        Value::Null,
    ));
    let (product, source_package) = CompactArtifact::from_bytes(data, &cancel)
        .expect("VERIFY decode stripped-artifact")
        .into_parts();
    assert!(source_package.is_none(), "VERIFY decode source-stripping");
    emit(observation(
        "verify",
        "stripped",
        "admitted",
        "artifact",
        Value::Null,
    ));
    let vm = link(product, Route::Vm, &cancel).expect("VERIFY link stripped-artifact");
    emit(observation(
        "link",
        "stripped-vm",
        "pass",
        "artifact",
        Value::Null,
    ));
    let result = run(&vm, &cancel, None, false, true);
    assert!(
        result.outcome.comparable(),
        "VERIFY execute stripped-artifact"
    );
    emit(observation(
        "execute",
        "stripped-vm",
        "completed",
        "artifact",
        result.events.clone(),
    ));
    result
}

fn run_compact(
    product: VerifiedCompactProgram,
    cancel: &CancellationToken,
    watched: bool,
    emit: &mut impl FnMut(Value),
) -> Option<Run> {
    let vm = match link(reseal(&product, cancel), Route::Vm, cancel) {
        Ok(program) => program,
        Err(error) => {
            let status = match error {
                LinkError::HostSchema { .. }
                | LinkError::HostField { .. }
                | LinkError::NativeImport { .. }
                | LinkError::NativeStorage(_)
                | LinkError::RecordSchema(_)
                | LinkError::RecordCollection { .. } => "provider-unavailable",
                _ => "rejected",
            };
            emit(observation(
                "link",
                "vm",
                status,
                "compact",
                json!(error.to_string()),
            ));
            return None;
        }
    };
    emit(observation("link", "vm", "pass", "compact", Value::Null));
    let Some(entry) = product.program().entry else {
        emit(observation(
            "entry",
            "vm",
            "entryless",
            "compact",
            Value::Null,
        ));
        return None;
    };
    let function = &product.program().functions[entry.index()];
    emit(observation(
        "entry",
        "vm",
        "selected",
        "compact",
        json!({
            "identity": format!("{:?}", function.identity.declaration),
            "body": entry.index(),
            "signature": format!("{:?}", function.signature),
            "type_arguments": format!("{:?}", function.identity.arguments),
            "arguments": [],
        }),
    ));
    let native = match link(product, Route::Jit, cancel) {
        Ok(program) => {
            emit(observation(
                "backend",
                "jit",
                "eligible",
                "compact",
                Value::Null,
            ));
            Some(program)
        }
        Err(error) if required_jit_ineligible(&error) => {
            emit(observation(
                "backend",
                "jit",
                "inconclusive",
                "compact",
                json!(error.to_string()),
            ));
            None
        }
        Err(error) => panic!("VERIFY backend compact-jit-preparation {error}"),
    };
    emit(observation(
        "execute",
        "vm",
        "started",
        "compact",
        Value::Null,
    ));
    let reference = run(&vm, cancel, None, false, watched);
    let status = if reference.outcome.comparable() {
        "completed"
    } else {
        "inconclusive"
    };
    emit(observation(
        "execute",
        "vm",
        status,
        "compact",
        reference.events.clone(),
    ));
    if let Some(program) = native {
        emit(observation(
            "execute",
            "jit",
            "started",
            "compact",
            Value::Null,
        ));
        let actual = run(&program, cancel, None, false, watched);
        let comparable = actual.outcome.comparable() && reference.outcome.comparable();
        emit(observation(
            "execute",
            "jit",
            if comparable {
                "completed"
            } else {
                "inconclusive"
            },
            "compact",
            actual.events,
        ));
        assert!(
            actual.actual_native
                || actual.work.first_entry.is_none() && actual.outcome.interrupted(),
            "VERIFY execute compact-target-fallback"
        );
        if comparable {
            assert_eq!(
                reference.outcome, actual.outcome,
                "VERIFY execute compact-outcome"
            );
        }
    }
    Some(reference)
}

pub fn run(
    program: &Program,
    cancel: &CancellationToken,
    stress: Option<Schedule>,
    read_trace: bool,
    watched: bool,
) -> Run {
    run_with(program, stress, read_trace, |actor| {
        let result = if watched {
            with_watchdog(actor, |actor| actor.run_entry_with_cancel(cancel))
        } else {
            actor.run_entry_with_cancel(cancel)
        };
        match result {
            Ok(returned) => Outcome::Return(value(&returned)),
            Err(error) => fault(&error),
        }
    })
}

/// Reuse one actor and binding for the whole sequence. Observe each
/// invocation separately so initial bank growth cannot hide behind warm-up.
#[cfg(feature = "metamorphic_jit")]
pub(crate) fn kernel_calls<const N: usize>(
    program: &Program,
    args: (i32, i32, bool),
    cancel: &CancellationToken,
) -> [Run; N] {
    let function = program
        .bind::<(i32, i32, bool), i32>("kernel")
        .expect("bind exported verification kernel");
    let mut actor = program.runtime(LIMITS);
    array::from_fn(|_| {
        observe(program, &mut actor, None, false, |actor| {
            match actor.call_with_cancel(function, args, cancel) {
                Ok(returned) => Outcome::Return(json!({"i32": returned})),
                Err(error) => fault(&error),
            }
        })
    })
}

fn run_with(
    program: &Program,
    stress: Option<Schedule>,
    read_trace: bool,
    invoke: impl FnOnce(&mut Runtime) -> Outcome,
) -> Run {
    let mut actor = program.runtime(LIMITS);
    if let Some(schedule) = stress {
        actor.set_gc_stress(schedule);
    }
    observe(program, &mut actor, stress, read_trace, invoke)
}

fn observe(
    program: &Program,
    actor: &mut Runtime,
    stress: Option<Schedule>,
    read_trace: bool,
    invoke: impl FnOnce(&mut Runtime) -> Outcome,
) -> Run {
    actor.start_backend_observation();
    let ((outcome, counts), work) = measure_invocation(|| {
        let outcome = invoke(actor);
        (
            outcome,
            actor
                .take_backend_observation()
                .expect("enabled observation"),
        )
    });
    let work = work.expect("independent measurement scope");
    let trace = read_trace.then(|| {
        let trace = program.bind::<(), i64>("trace").expect("trace export");
        let mut encoded = actor
            .call(trace, ())
            .expect("read committed effects after entry");
        assert!(
            encoded >= 0,
            "VERIFY execute invalid-ordered-trace {encoded}"
        );
        let mut tags = Vec::new();
        while encoded != 0 {
            tags.push(encoded.rem_euclid(257));
            encoded /= 257;
        }
        tags.reverse();
        tags
    });
    let stress = actor.gc_stress_statistics().map(|stats| {
        json!({"schedule": format!("{stress:?}"), "version": 1,
            "opportunities": stats.opportunities, "requested": stats.requested,
            "deferred": stats.deferred, "completed": stats.completed, "decisions": stats.decisions})
    });
    Run {
        events: json!({
            "outcome": format!("{outcome:?}"), "trace": trace,
            "jit": counts.jit, "vm": counts.interpreted, "aot": counts.aot,
            "first_entry": format!("{:?}", work.first_entry),
            "runtime_entries": work.runtime_entries, "private_entries": work.private_entries,
            "native_calls": work.native_calls, "leaves": work.leaves, "copied_bytes": work.copied_bytes,
            "helpers": work.helpers, "allocations": work.allocations, "allocated_bytes": work.allocated_bytes,
            "collections": work.collections, "stress": stress,
        }),
        outcome,
        trace,
        work,
        actual_native: work.first_entry == Some(InvocationEntry::Jit)
            && counts.jit > 0
            && counts.aot == 0,
    }
}

fn with_watchdog<T>(actor: &mut Runtime, run: impl FnOnce(&mut Runtime) -> T) -> T {
    const { assert!(EXECUTION_CANCELLATION) };
    let watchdog = actor.arm_watchdog();
    let (complete, wait) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || {
            if wait
                .recv_timeout(Duration::from_millis(TIMEOUT_MS))
                .is_err()
            {
                watchdog.expire();
            }
        });
        let result = run(actor);
        let _ = complete.send(());
        result
    })
}
