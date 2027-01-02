use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
#[cfg(feature = "cancellation")]
use kagari_bytecode::word::Opcode;
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
};
use kagari_source::source::SourceFile;
use kagari_types::{language::binding::result, scalar::BuiltinType, ty::Ty};

use crate::{
    api::{
        engine::{Engine, registration::HostPackage},
        program::BindError,
        runtime::{
            Runtime,
            dynamic::Value,
            entry::{EntryOutcome, EntryTask},
        },
    },
    code::tests::patch,
    compact::Update,
    heap::GcError,
    host::HostFault,
    native::bundled::CompactProviders,
    vm::{Fault, RuntimeLimits, driver::DriveStatus},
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
    library.entry = None;
    let mut library = engine
        .link(stripped(library, &cancel), &cancel)
        .unwrap()
        .runtime(RuntimeLimits::default());
    assert!(
        matches!(library.run_entry_with_cancel(&cancel), Err(error) if matches!(error.fault, Fault::InvalidEntry) && error.location.is_none())
    );
    assert!(
        matches!(library.start_entry_with_cancel(&cancel), Err(error) if matches!(error.fault, Fault::InvalidEntry))
    );
    assert_eq!(library.drive_ready().unwrap(), DriveStatus::Idle);

    let program = engine.link(stripped(draft, &cancel), &cancel).unwrap();
    assert!(matches!(
        program.bind::<(), i32>("main"),
        Err(BindError::Missing)
    ));
    let mut runtime = program.runtime(RuntimeLimits::default());
    let sync = runtime.run_entry().unwrap();
    assert_eq!(sync.scalar::<i32>(), Some(12));
    assert_eq!(sync.scalar::<u32>(), None);
    let task = runtime.start_entry().unwrap();
    assert!(task.outcome().is_none());
    let done = finish(&mut runtime, &task);
    assert_eq!(done.result().unwrap().scalar::<i32>(), Some(12));
}

fn scalar_runtime() -> Runtime {
    let cancel = CancellationToken::default();
    Engine::default()
        .link(
            stripped(compile(SCALAR_URI, SCALAR, &cancel), &cancel),
            &cancel,
        )
        .unwrap()
        .runtime(RuntimeLimits::default())
}

#[test]
fn entry_watchdog_applies_once_to_execution_not_admission() {
    let cancel = CancellationToken::default();
    let mut runtime = scalar_runtime();

    runtime.arm_watchdog().expire();
    assert!(matches!(runtime.run_entry(), Err(error) if matches!(error.fault, Fault::Cancelled)));
    assert_eq!(runtime.run_entry().unwrap().scalar::<i32>(), Some(12));

    runtime.arm_watchdog().expire();
    assert!(
        matches!(runtime.run_entry_with_cancel(&cancel), Err(error) if matches!(error.fault, Fault::Cancelled))
    );
    assert!(cancel.check().is_ok());

    runtime.arm_watchdog().expire();
    let queued = runtime.start_entry_with_cancel(&cancel).unwrap();
    assert!(matches!(runtime.drive_ready(), Err(error) if matches!(error.fault, Fault::Cancelled)));
    assert!(queued.outcome().is_none());
    assert_eq!(
        finish(&mut runtime, &queued)
            .result()
            .unwrap()
            .scalar::<i32>(),
        Some(12)
    );
}

#[test]
fn pending_entry_drop_and_external_cancellation_retire_without_running_script() {
    let cancel = CancellationToken::default();
    let mut runtime = scalar_runtime();
    let abandoned = runtime.start_entry().unwrap();
    let subscribed = runtime.start_entry_with_cancel(&cancel).unwrap();
    drop(abandoned);
    assert!(subscribed.outcome().is_none());
    cancel.cancel();
    assert!(subscribed.outcome().is_none());
    assert_eq!(
        runtime
            .drive_observed(&mut |_| panic!("cancelled entry ran script"))
            .unwrap(),
        DriveStatus::Idle
    );
    let outcome = subscribed.outcome().expect("cancelled entry retired");
    assert!(matches!(outcome.result(), Err(error) if matches!(error.fault, Fault::Cancelled)));
    assert!(matches!(
        runtime.start_entry_with_cancel(&cancel),
        Err(error) if matches!(error.fault, Fault::Cancelled) && error.location.is_none()
    ));
    assert_eq!(runtime.run_entry().unwrap().scalar::<i32>(), Some(12));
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
    let mut runtime = program.runtime(RuntimeLimits::default());
    let queued = runtime.start_entry_with_cancel(&cancel).unwrap();
    let changed = SCALAR
        .replace("n: i32", "amount: i32")
        .replace("n + 3", "amount + 2147483647")
        .replace("add_three(9)", "4");
    let update = Update(patch::edit(
        &program.patch_base().0,
        SCALAR_URI,
        SCALAR,
        &changed,
        &cancel,
    ));
    program.publish(update).unwrap();
    assert_eq!(
        program.function_metadata("add_three").unwrap().parameters,
        [Some("amount".into())]
    );
    assert_eq!(
        runtime
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(4)
    );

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
        "amount + 2147483647"
    );
    let add = program.bind::<(i32,), i32>("add_three").unwrap();
    let sync_error = runtime.call_with_cancel(add, (1,), &cancel).unwrap_err();
    let sync_location = sync_error.location.unwrap();
    assert_eq!(location.image_id, sync_location.image_id);
    assert_eq!(location.pc, sync_location.pc);
    assert_eq!(
        source.fingerprint,
        sync_location.source.unwrap().fingerprint
    );
    assert_eq!(
        runtime
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(4)
    );
}

#[cfg(feature = "cancellation")]
#[test]
fn running_entry_observes_local_or_forwarded_cancellation_and_owner_drop() {
    let cancel = CancellationToken::default();
    let program = Engine::default()
        .link(stripped(compile(LOOP_URI, LOOP, &cancel), &cancel), &cancel)
        .unwrap();
    let mut runtime = program.runtime(RuntimeLimits::default());
    let local = runtime.start_entry_with_cancel(&cancel).unwrap();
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

    let running = runtime.start_entry_with_cancel(&cancel).unwrap();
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
        matches!(runtime.run_entry_with_cancel(&cancel), Err(error) if matches!(error.fault, Fault::Cancelled) && error.location.is_none())
    );

    let mut abandoned = Some(runtime.start_entry().unwrap());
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
fn propagated_err_payload_outlives_the_entry_result() {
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
    let mut runtime = program.runtime(RuntimeLimits::default());
    let task = runtime.start_entry_with_cancel(&cancel).unwrap();
    let outcome = finish(&mut runtime, &task);
    let values = [
        runtime.run_entry_with_cancel(&cancel).unwrap(),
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
        let mut sibling = program.runtime(RuntimeLimits::default());
        assert!(matches!(
            sibling.entry_failure(&value),
            Err(error) if matches!(error.fault, Fault::Heap(GcError::InvalidSlot))
        ));
        let failure = runtime.entry_failure(&value).unwrap().expect("outer Err");
        assert!(matches!(
            runtime.entry_dynamic(&value, &cancel).unwrap(),
            Some((Value::String(text), true)) if text == "original error"
        ));
        let Some((Value::StringRoot(root), true)) =
            runtime.entry_dynamic_rooted(&value, &cancel).unwrap()
        else {
            panic!("expected a rooted error string");
        };
        assert_eq!(runtime.borrow(&root).unwrap(), "original error");
        drop((root, value));
        // Collect after dropping the enclosing Result: the payload has its own lease.
        drop(
            runtime
                .root_string_with_cancel(&" ".repeat(512 * 1024), &cancel)
                .unwrap(),
        );
        let text = failure.payload.string_root().unwrap();
        assert_eq!(runtime.borrow(&text).unwrap(), "original error");
    }

    let success = engine
        .link(
            prepare(&RESULT.replace("produce(true,", "produce(false,")),
            &cancel,
        )
        .unwrap();
    let mut runtime = success.runtime(RuntimeLimits::default());
    let value = runtime.run_entry_with_cancel(&cancel).unwrap();
    assert!(runtime.entry_failure(&value).unwrap().is_none());
    assert!(matches!(
        runtime.entry_dynamic(&value, &cancel).unwrap(),
        Some((Value::I32(42), false))
    ));
}

#[test]
fn entry_checks_host_authority_only_when_exporting_the_selected_payload() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(
        "compact-kernel-entry-host.kgr",
        include_str!("../../../tests/fixtures/compact-kernel-entry-host.kgr"),
    );
    let player = DefinitionId::root(file.module_identity().clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Player", 0)
        .unwrap();
    let provider = ExecutableModule {
        identity: file.module_identity().clone(),
        native_declarations: vec![],
        native_storage: vec![],
        host_schemas: vec![TypeDeclaration {
            declaration: player.clone(),
            definition: TypeDef {
                name: "Player".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Hidden,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_fields: vec![],
    };
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        &[provider],
        &cancel,
        |package| package.bind_dynamic_host::<i32>(&player, vec![]),
    )
    .unwrap();
    let program = engine
        .link(stripped(draft, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let player_type = program.dynamic_host_type::<i32>(&player).unwrap();
    let ty = player_type.ty();
    let supply = program.function("supply").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    for fail in [false, true] {
        let registration = actor.register_dynamic_host(&player_type, 11).unwrap();
        let root = actor.root_dynamic_host(&registration).unwrap();
        actor
            .call_dynamic(&supply, &[Value::Host(root), Value::Bool(fail)])
            .unwrap();
        let outer = actor.run_entry().unwrap();
        let inner = actor.entry_failure(&outer).unwrap().unwrap().payload;
        assert_eq!(inner.ty(), &result(ty.clone(), ty.clone()));
        let failure = actor.entry_failure(&inner).unwrap();
        assert_eq!(failure.as_ref().map(|e| e.payload.ty()), fail.then_some(ty));
        for inspected in [
            actor.entry_dynamic(&inner, &cancel),
            actor.entry_dynamic_rooted(&inner, &cancel),
        ] {
            assert!(matches!(inspected.unwrap(), Some((Value::Host(host), err))
                if host.ty() == ty && err == fail));
        }

        actor.remove_dynamic_host(&registration).unwrap();
        actor.collect_idle().unwrap();
        // The outer Err still exports an opaque Result, not the proxy it contains.
        let nested = actor.entry_failure(&outer).unwrap().unwrap().payload;
        assert_eq!(nested.ty(), inner.ty());
        assert!(actor.entry_dynamic(&outer, &cancel).unwrap().is_none());
        if fail {
            assert!(matches!(actor.entry_failure(&nested), Err(error)
                if matches!(error.fault, Fault::Host(HostFault::StaleHandle))));
        } else {
            assert!(actor.entry_failure(&nested).unwrap().is_none());
        }
        for inspected in [
            actor.entry_dynamic(&nested, &cancel),
            actor.entry_dynamic_rooted(&nested, &cancel),
        ] {
            assert!(matches!(
                inspected.unwrap_err().fault,
                Fault::Host(HostFault::StaleHandle)
            ));
        }
    }
}

fn finish(runtime: &mut Runtime, task: &EntryTask) -> EntryOutcome {
    assert_eq!(runtime.drive_ready().unwrap(), DriveStatus::Idle);
    task.outcome().expect("entry reached a terminal state")
}
