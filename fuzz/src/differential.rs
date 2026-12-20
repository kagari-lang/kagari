//! Compare fresh VM, JIT, and stress actors against typed source expectations.

use std::cell::RefCell;

use kagari::engine::source::{ArtifactOptions, SourceSession, prepare};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_runtime::compact::{
    LinkError, Program,
    gc_stress::Schedule,
    jit::{EntryRejection, JitPreparationError},
};
use kagari_source::source::SourceFile;
use kagari_stdlib::{
    portable::{InstallationOptions, install},
    selection::{Selection, StdModule},
};
use serde_json::{Value, json};

use crate::{
    execution::{
        Outcome, Route, Run, every_collection, link, link_with_engine, observation, reseal, run,
    },
    smith::{self, Expected},
};

thread_local! {
    static CORE_SESSION: RefCell<Option<SourceSession>> = const { RefCell::new(None) };
    static COLLECTIONS_SESSION: RefCell<Option<SourceSession>> = const { RefCell::new(None) };
}

fn fresh_core_session(cancel: &CancellationToken) -> SourceSession {
    CORE_SESSION.with(|slot| {
        let mut slot = slot.borrow_mut();
        let template = slot.get_or_insert_with(|| {
            SourceSession::core(Some("/verification"), cancel).expect("closed Core source session")
        });
        template.new_session()
    })
}

fn fresh_collections_session(cancel: &CancellationToken) -> SourceSession {
    COLLECTIONS_SESSION.with(|slot| {
        let mut slot = slot.borrow_mut();
        let template = slot.get_or_insert_with(|| {
            SourceSession::with_std_modules(Some("/verification"), [StdModule::Collections], cancel)
                .expect("closed Core + Collections source session")
        });
        template.new_session()
    })
}

pub fn compile(source: &str, cancel: &CancellationToken) -> VerifiedCompactProgram {
    compile_with_session(fresh_core_session(cancel), source, cancel)
}

fn compile_collections(source: &str, cancel: &CancellationToken) -> VerifiedCompactProgram {
    compile_with_session(fresh_collections_session(cancel), source, cancel)
}

fn compile_with_session(
    session: SourceSession,
    source: &str,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let checked = match session.compile_source(SourceFile::new("memory:///verify.kgr", source)) {
        Ok(checked) => checked,
        Err(error) => panic!("VERIFY compile valid-source {error}\n{error:?}\n{source}"),
    };
    let mut options = ArtifactOptions::default().with_overflow_checks(true);
    options.lowering.cancel = cancel.clone();
    prepare(&checked, &options.lowering)
        .unwrap_or_else(|error| panic!("VERIFY compile compact-preparation {error}\n{source}"))
}

fn link_case(
    product: VerifiedCompactProgram,
    route: Route,
    collections: bool,
    cancel: &CancellationToken,
) -> Result<Program, LinkError> {
    if collections {
        let mut selection = Selection::default();
        selection.extend([StdModule::Collections]);
        let engine = install(selection, InstallationOptions::default(), cancel)
            .expect("closed Core/Alloc/Collections providers")
            .into_engine();
        link_with_engine(engine, product, route, cancel)
    } else {
        link(product, route, cancel)
    }
}

pub fn stripped(product: &VerifiedCompactProgram, cancel: &CancellationToken) -> Vec<u8> {
    CompactArtifact::from_verified(reseal(product, cancel), cancel)
        .expect("construct stripped artifact")
        .to_bytes(cancel)
        .expect("encode stripped artifact")
}

pub struct Coverage {
    pub native: usize,
    pub jit_fallbacks: Vec<EntryRejection>,
    pub vm_collections: u64,
    pub seeded_collections: u64,
    pub native_collections: u64,
    pub private_entries: [u64; 2],
    pub trapped: bool,
}

pub fn check_input(data: &[u8], emit: impl FnMut(Value)) -> Option<Coverage> {
    replay_input(data, emit, |_| {}, |_| {})
}

pub fn replay_input(
    data: &[u8],
    mut emit: impl FnMut(Value),
    capture_source: impl FnOnce(&str),
    capture_artifact: impl FnOnce(&[u8]),
) -> Option<Coverage> {
    let Some(case) = smith::from_bytes(data) else {
        emit(observation(
            "generate",
            "source",
            "skipped",
            "recipe",
            json!(data.len()),
        ));
        return None;
    };
    capture_source(&case.source);
    let cancel = CancellationToken::default();
    emit(observation(
        "generate",
        "source",
        "pass",
        case.name,
        json!(smith::VERSION),
    ));
    let product = if case.collections {
        compile_collections(&case.source, &cancel)
    } else {
        compile(&case.source, &cancel)
    };
    emit(observation(
        "compile",
        "source",
        "pass",
        case.name,
        Value::Null,
    ));
    let artifact = stripped(&product, &cancel);
    capture_artifact(&artifact);
    let (portable, source_package) = CompactArtifact::from_bytes(&artifact, &cancel)
        .expect("decode stripped artifact")
        .into_parts();
    assert!(source_package.is_none(), "VERIFY decode source-stripping");
    let vm = link_case(
        reseal(&product, &cancel),
        Route::Vm,
        case.collections,
        &cancel,
    )
    .expect("link checked source");
    let read_trace = case.read_trace;
    let reference = run(&vm, &cancel, None, read_trace, false);
    assert_expected(case.name, &case.expected, case.trace, &reference);
    emit(observation(
        "execute",
        "vm",
        "pass",
        case.name,
        reference.events.clone(),
    ));
    let source_free =
        link_case(portable, Route::Vm, case.collections, &cancel).expect("link decoded artifact");
    let consumed = run(&source_free, &cancel, None, read_trace, false);
    assert!(
        reference.equivalent(&consumed),
        "VERIFY execute stripped-divergence {}",
        case.name
    );
    emit(observation(
        "execute",
        "stripped-vm",
        "pass",
        case.name,
        consumed.events,
    ));
    let mut native = 0;
    let mut jit_fallbacks = Vec::new();
    let mut native_collections = 0;
    let mut private_entries = [0; 2];
    for (index, route) in [Route::Jit, Route::Unoptimized].into_iter().enumerate() {
        let program = match link_case(reseal(&product, &cancel), route, case.collections, &cancel) {
            Ok(program) => program,
            Err(LinkError::Jit(JitPreparationError::UnsupportedEntry(reason))) => {
                jit_fallbacks.push(reason);
                emit(observation(
                    "backend",
                    route.label(),
                    "inconclusive",
                    case.name,
                    json!(reason.to_string()),
                ));
                continue;
            }
            Err(error) => panic!(
                "VERIFY backend differential-preparation {}: {error}",
                case.name
            ),
        };
        let code_bytes = program.native_code_bytes();
        assert!(
            code_bytes > 0,
            "VERIFY backend differential-empty-code {} {}",
            case.name,
            route.label()
        );
        emit(observation(
            "backend",
            route.label(),
            "eligible",
            case.name,
            json!({"installed_native_bytes": code_bytes}),
        ));
        let actual = run(&program, &cancel, None, read_trace, false);
        assert!(
            actual.actual_native,
            "VERIFY execute differential-target-fallback {} {}",
            case.name,
            route.label()
        );
        assert!(
            reference.equivalent(&actual),
            "VERIFY execute differential-divergence {} {} expected={} actual={}",
            case.name,
            route.label(),
            reference.events,
            actual.events
        );
        private_entries[index] = actual.work.private_entries;
        emit(observation(
            "execute",
            route.label(),
            "pass",
            case.name,
            actual.events,
        ));
        if case.managed {
            let stressed = run(
                &program,
                &cancel,
                Some(every_collection()),
                read_trace,
                false,
            );
            assert!(
                stressed.actual_native && reference.equivalent(&stressed),
                "VERIFY execute native-stress-divergence {} {}",
                case.name,
                route.label()
            );
            let completed = completed_collections(&stressed);
            native_collections += completed;
            let status = if completed == 0 {
                "inconclusive"
            } else {
                "pass"
            };
            emit(observation(
                "execute",
                route.label(),
                status,
                "native-gc-stress",
                stressed.events,
            ));
        }
        native += 1;
    }
    let mut vm_collections = 0;
    let mut seeded_collections = 0;
    for schedule in [every_collection(), Schedule::Seeded(0)] {
        let actual = run(&vm, &cancel, Some(schedule), read_trace, false);
        assert!(
            reference.equivalent(&actual),
            "VERIFY execute stress-divergence {} actual={}",
            case.name,
            actual.events
        );
        let collected = completed_collections(&actual);
        if matches!(schedule, Schedule::Seeded(_)) && case.managed {
            let repeated = run(&vm, &cancel, Some(schedule), read_trace, false);
            assert_eq!(
                actual.events["stress"], repeated.events["stress"],
                "VERIFY execute gc-schedule-drift {}",
                case.name
            );
        }
        match schedule {
            Schedule::Every(_) => vm_collections = collected,
            Schedule::Seeded(_) => seeded_collections = collected,
        }
        let status = if collected == 0 {
            "inconclusive"
        } else {
            "pass"
        };
        emit(observation(
            "execute",
            "stress-vm",
            status,
            case.name,
            actual.events,
        ));
    }
    Some(Coverage {
        native,
        jit_fallbacks,
        vm_collections,
        seeded_collections,
        native_collections,
        private_entries,
        trapped: matches!(reference.outcome, Outcome::Fault { .. }),
    })
}

fn completed_collections(run: &Run) -> u64 {
    run.events["stress"]["completed"].as_u64().unwrap()
}

fn assert_expected(contract: &str, expected: &Expected, trace: Option<&[i64]>, actual: &Run) {
    if matches!(expected, Expected::Differential) {
        assert!(
            actual.outcome.comparable(),
            "VERIFY execute differential-vm-incomparable {contract} actual={}",
            actual.events
        );
        return;
    }
    let correct = match expected {
        Expected::Overflow => {
            matches!(&actual.outcome, Outcome::Fault { code: "KG_RUNTIME_SCRIPT_TRAP", message, .. } if message == "integer overflow")
        }
        Expected::I32(value) => actual.outcome == Outcome::Return(json!({"i32": value})),
        Expected::I64(value) => actual.outcome == Outcome::Return(json!({"i64": value})),
        Expected::U64(value) => actual.outcome == Outcome::Return(json!({"u64": value})),
        Expected::F64(value) => {
            actual.outcome == Outcome::Return(json!({"f64-bits": value.to_bits()}))
        }
        Expected::Bool(value) => actual.outcome == Outcome::Return(json!({"bool": value})),
        Expected::Char(value) => actual.outcome == Outcome::Return(json!({"char": value})),
        Expected::Differential => unreachable!(),
    };
    assert!(
        correct,
        "VERIFY execute independent-result {contract} expected={expected:?} actual={}",
        actual.events
    );
    assert_eq!(
        actual.trace.as_deref(),
        trace,
        "VERIFY execute ordered-effects {contract}"
    );
}
