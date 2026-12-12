use kagari_base::cancellation::CancellationToken;
#[cfg(feature = "cancellation")]
use kagari_bytecode::word::Opcode;
use kagari_source::source::SourceFile;
use kagari_types::{language::binding::result, scalar::BuiltinType, ty::Ty};

use crate::{
    api::{
        engine::Engine,
        program::BindError,
        runtime::{
            Runtime,
            entry::{EntryOutcome, EntryTask},
        },
    },
    code::tests::wire_draft,
    heap::GcError,
    native::bundled::CompactProviders,
    vm::{Fault, Limits, driver::DriveStatus},
};

use super::{compile, compile_fixture, stripped};

const SCALAR_URI: &str = "compact-kernel-entry-scalar.kgr";
const SCALAR: &str = include_str!("../../../tests/fixtures/compact-kernel-entry-scalar.kgr");
#[cfg(feature = "cancellation")]
const LOOP_URI: &str = "compact-kernel-entry-loop.kgr";
#[cfg(feature = "cancellation")]
const LOOP: &str = include_str!("../../../tests/fixtures/compact-kernel-entry-loop.kgr");
const RESULT_URI: &str = "compact-kernel-entry-result.kgr";
const RESULT: &str = include_str!("../../../tests/fixtures/compact-kernel-entry-result.kgr");

#[test]
fn verified_entry_is_not_a_named_export_and_returns_the_declared_scalar() {
    let cancel = CancellationToken::default();
    let engine = Engine::default();
    let draft = compile(SCALAR_URI, SCALAR, &cancel);
    let mut library = draft.clone();
    library.exports.entry = None;
    let mut library = engine
        .link(stripped(library, &cancel), &cancel)
        .unwrap()
        .runtime(Limits::default());
    assert!(
        matches!(library.run_entry(&cancel), Err(error) if matches!(error.fault, Fault::InvalidEntry) && error.location.is_none())
    );
    assert!(
        matches!(library.start_entry(&cancel), Err(error) if matches!(error.fault, Fault::InvalidEntry))
    );
    assert_eq!(library.drive_ready().unwrap(), DriveStatus::Idle);

    let program = engine.link(stripped(draft, &cancel), &cancel).unwrap();
    assert!(matches!(
        program.bind::<(), i32>("main"),
        Err(BindError::Missing)
    ));
    let mut runtime = program.runtime(Limits::default());
    let sync = runtime.run_entry(&cancel).unwrap();
    assert_eq!(sync.scalar::<i32>(), Some(12));
    assert_eq!(sync.scalar::<u32>(), None);
    let task = runtime.start_entry(&cancel).unwrap();
    assert!(task.outcome().is_none());
    let done = finish(&mut runtime, &task);
    assert_eq!(done.result().unwrap().scalar::<i32>(), Some(12));
}

#[test]
fn queued_entry_keeps_its_body_across_reload_and_reports_the_actual_failing_body() {
    let cancel = CancellationToken::default();
    let program = Engine::default()
        .link(
            stripped(compile(SCALAR_URI, SCALAR, &cancel), &cancel),
            &cancel,
        )
        .unwrap()
        .into_shared();
    let mut runtime = program.runtime(Limits::default());
    let queued = runtime.start_entry(&cancel).unwrap();
    let changed = SCALAR
        .replace("n + 3", "n + 2147483647")
        .replace("add_three(9)", "4");
    let update = program
        .prepare_update(wire_draft(compile(SCALAR_URI, &changed, &cancel)), &cancel)
        .unwrap();
    program.publish(update).unwrap();
    assert_eq!(runtime.run_entry(&cancel).unwrap().scalar::<i32>(), Some(4));

    // The old root still invokes add_three, but that call selects the current
    // body. The error must name the callee and its new source, not the entry.
    let outcome = finish(&mut runtime, &queued);
    let error = outcome
        .result()
        .err()
        .expect("overflow in the current callee");
    assert!(matches!(error.fault, Fault::Overflow));
    let location = error.location.as_ref().unwrap();
    assert_eq!(location.epoch, 1);
    assert_eq!(location.function.declaration.name(), Some("add_three"));
    let source = location.source.as_ref().unwrap();
    assert!(source.uri.ends_with(SCALAR_URI));
    assert_eq!(
        &changed[source.span.start as usize..source.span.end as usize],
        "n + 2147483647"
    );
    let add = program.bind::<(i32,), i32>("add_three").unwrap();
    let sync_error = runtime.call(add, (1,), &cancel).unwrap_err();
    let sync_location = sync_error.location.unwrap();
    assert_eq!(location.image_id, sync_location.image_id);
    assert_eq!(location.pc, sync_location.pc);
    assert_eq!(
        source.fingerprint,
        sync_location.source.unwrap().fingerprint
    );
    assert_eq!(runtime.run_entry(&cancel).unwrap().scalar::<i32>(), Some(4));
}

#[cfg(feature = "cancellation")]
#[test]
fn running_entry_observes_local_or_forwarded_cancellation_and_owner_drop() {
    let cancel = CancellationToken::default();
    let program = Engine::default()
        .link(stripped(compile(LOOP_URI, LOOP, &cancel), &cancel), &cancel)
        .unwrap();
    let mut runtime = program.runtime(Limits::default());
    let local = runtime.start_entry(&cancel).unwrap();
    let mut local_edge = None;
    assert_eq!(
        runtime
            .drive_observed(&mut |point| {
                if matches!(point.opcode(), Opcode::JumpBack | Opcode::JumpBackLong) {
                    assert!(local_edge.replace(point.location(0).unwrap()).is_none());
                    local.cancel();
                }
            })
            .unwrap(),
        DriveStatus::Idle
    );
    let outcome = local.outcome().expect("cancelled running entry retired");
    let error = outcome.result().err().unwrap();
    assert!(matches!(error.fault, Fault::Cancelled));
    assert_eq!(
        error.location.as_ref().unwrap().function.declaration.name(),
        Some("spin")
    );
    assert_eq!(error.location.as_ref().unwrap().pc, local_edge.unwrap().pc);
    assert!(cancel.check().is_ok());

    let running = runtime.start_entry(&cancel).unwrap();
    let mut forwarded_edge = None;
    assert_eq!(
        runtime
            .drive_observed(&mut |point| {
                if matches!(point.opcode(), Opcode::JumpBack | Opcode::JumpBackLong) {
                    assert!(forwarded_edge.replace(point.location(0).unwrap()).is_none());
                    cancel.cancel();
                }
            })
            .unwrap(),
        DriveStatus::Idle
    );
    let outcome = running
        .outcome()
        .expect("forwarded cancellation retired entry");
    let error = outcome.result().err().unwrap();
    assert!(matches!(error.fault, Fault::Cancelled));
    assert_eq!(
        error.location.as_ref().unwrap().function.declaration.name(),
        Some("spin")
    );
    assert_eq!(
        error.location.as_ref().unwrap().pc,
        forwarded_edge.unwrap().pc
    );
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    assert!(
        matches!(runtime.run_entry(&cancel), Err(error) if matches!(error.fault, Fault::Cancelled) && error.location.is_none())
    );

    let mut abandoned = Some(runtime.start_entry(&CancellationToken::default()).unwrap());
    let mut dropped_at_back_edge = false;
    assert_eq!(
        runtime
            .drive_observed(&mut |point| {
                if matches!(point.opcode(), Opcode::JumpBack | Opcode::JumpBackLong) {
                    assert!(!dropped_at_back_edge);
                    assert_eq!(
                        point.location(0).unwrap().function.declaration.name(),
                        Some("spin")
                    );
                    dropped_at_back_edge = true;
                    drop(abandoned.take().unwrap());
                }
            })
            .unwrap(),
        DriveStatus::Idle
    );
    assert!(dropped_at_back_edge);
    assert!(abandoned.is_none());
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
}

#[test]
fn returned_err_keeps_the_payload_lease_and_propagated_constructor_trace() {
    let cancel = CancellationToken::default();
    let prepare = |source: &str| {
        stripped(
            compile_fixture(
                SourceFile::new(RESULT_URI, source),
                None,
                &["result", "convert"],
                &cancel,
            ),
            &cancel,
        )
    };
    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let program = engine.link(prepare(RESULT), &cancel).unwrap();
    let mut runtime = program.runtime(Limits::default());
    let task = runtime.start_entry(&cancel).unwrap();
    let outcome = finish(&mut runtime, &task);
    let values = [
        runtime.run_entry(&cancel).unwrap(),
        outcome.result().unwrap(),
    ];
    drop((task, outcome));
    for value in values {
        assert_eq!(
            value.ty(),
            &result(
                Ty::builtin(BuiltinType::I32),
                Ty::builtin(BuiltinType::String)
            )
        );
        let mut sibling = program.runtime(Limits::default());
        assert!(matches!(
            sibling.entry_failure(&value),
            Err(error) if matches!(error.fault, Fault::Heap(GcError::InvalidSlot))
        ));
        let failure = runtime.entry_failure(&value).unwrap().expect("outer Err");
        drop(value);
        // Collect after dropping the enclosing Result: the payload has its own lease.
        drop(
            runtime
                .root_string(&" ".repeat(512 * 1024), &cancel)
                .unwrap(),
        );
        let text = failure.payload.string_root().unwrap();
        assert_eq!(runtime.string(&text).unwrap(), "original error");
        let trace = failure.trace.unwrap();
        assert_eq!(
            trace.frames()[0].function.declaration.name(),
            Some("produce")
        );
        let source = trace.frames()[0].source.as_ref().unwrap();
        assert!(source.uri.ends_with(RESULT_URI));
        assert_eq!(
            &RESULT[source.span.start as usize..source.span.end as usize],
            "Err(\"original {label}\")"
        );
    }

    let success = engine
        .link(
            prepare(&RESULT.replace("produce(true,", "produce(false,")),
            &cancel,
        )
        .unwrap();
    let mut runtime = success.runtime(Limits::default());
    let value = runtime.run_entry(&cancel).unwrap();
    assert!(runtime.entry_failure(&value).unwrap().is_none());
}

fn finish(runtime: &mut Runtime, task: &EntryTask) -> EntryOutcome {
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    task.outcome().expect("entry reached a terminal state")
}
