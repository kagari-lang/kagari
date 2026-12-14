use std::{
    slice,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        FnDecl, NativeDeclaration,
        callable::CallableImplementation,
        executable::ExecutableModule,
        host::{HostCallPolicy, HostFunctionEffects, HostPassingStyle},
    },
    native_import::binding_id,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};
use rstest::rstest;

use crate::{
    api::engine::registration::HostPackage,
    host::HostError,
    native::{binding::NativeFault, bundled::CompactProviders},
    vm::{ExecutionError, Fault, RuntimeLimits, driver::DriveStatus},
};

use super::{compile_fixture, stripped};

const URI: &str = "compact-kernel-watchdog.kgr";
const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-watchdog.kgr");
const TEST_TIMEOUT: Duration = Duration::from_secs(5);
const DEADLINE: Duration = Duration::from_millis(10);

enum Activation {
    Ready,
    Sync,
}

#[rstest]
#[case::ready(Activation::Ready)]
#[case::sync(Activation::Sync)]
fn watchdog_timer_interrupts_only_the_active_actor(#[case] activation: Activation) {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(URI, SOURCE);
    let provider = recorder(&file);
    let (started, wait_for_start) = mpsc::channel();
    let (finished, wait_for_timer) = mpsc::channel();
    let wait_for_timer = Mutex::new(wait_for_timer);
    let effects = Arc::new(Mutex::new(Vec::new()));
    let (engine, ()) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&provider),
        &cancel,
        |package| {
            let effects = effects.clone();
            package.bind_host_text(
                &provider.native_declarations[0].declaration,
                move |text, ctx| {
                    effects.lock().unwrap().push(text.to_owned());
                    if text == "started" {
                        started.send(()).unwrap();
                        wait_for_timer
                            .lock()
                            .unwrap()
                            .recv_timeout(TEST_TIMEOUT)
                            .unwrap();
                        assert!(ctx.check().is_err());
                        return Err(HostError::new("discard this provider error on timeout"));
                    }
                    Ok(())
                },
            )
        },
    )
    .unwrap();
    let draft = compile_fixture(file, Some(&provider), &[], &cancel);
    let verified = stripped(draft, &cancel);
    let program = engine.link(verified, &cancel).unwrap().into_shared();
    let watched = program.bind::<(), ()>("watched").unwrap();
    let watched_task = program.bind_async::<(), ()>("watched_task").unwrap();
    let healthy = program.bind_async::<(), i32>("healthy").unwrap();
    let mut actor = program.runtime(RuntimeLimits::default());
    let task = (!matches!(activation, Activation::Sync))
        .then(|| actor.submit_with_cancel(watched_task, (), &cancel).unwrap());
    let queued = actor.submit_with_cancel(healthy, (), &cancel).unwrap();
    let watchdog = actor.arm_watchdog();

    thread::scope(|scope| {
        let cancel = &cancel;
        scope.spawn(move || {
            // Start the clock only once the watched actor is inside Native.
            wait_for_start.recv_timeout(TEST_TIMEOUT).unwrap();
            thread::sleep(DEADLINE);
            watchdog.expire();
            // The watched actor is still active and its expiry is live.
            let mut sibling = program.runtime(RuntimeLimits::default());
            let task = sibling.submit_with_cancel(healthy, (), cancel).unwrap();
            assert_eq!(sibling.drive_ready().unwrap(), DriveStatus::Idle);
            assert_eq!(task.outcome().unwrap().result().unwrap(), 42);
            finished.send(()).unwrap();
        });
        match activation {
            Activation::Ready => assert!(
                matches!(actor.drive_ready(), Err(error) if matches!(error.fault, Fault::Cancelled))
            ),
            Activation::Sync => {
                assert_watched_failure(&actor.call_with_cancel(watched, (), cancel).unwrap_err());
            }
        }
    });
    if let Some(task) = task {
        let outcome = task.outcome().expect("timed-out task was retired");
        assert_watched_failure(outcome.result().unwrap_err());
    }
    assert_eq!(*effects.lock().unwrap(), ["started"]);
    assert!(cancel.check().is_ok());
    assert!(queued.outcome().is_none());

    // Reuse the same actor without an arm. A completed drive's late
    // timer must also be unable to cancel a subsequent, freshly armed drive.
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(queued.outcome().unwrap().result().unwrap(), 42);
    let cancelled = actor.submit_with_cancel(healthy, (), &cancel).unwrap();
    cancelled.cancel();
    let queued = actor.submit_with_cancel(healthy, (), &cancel).unwrap();
    let stale = actor.arm_watchdog();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    assert_eq!(queued.outcome().unwrap().result().unwrap(), 42);
    let next = actor.submit_with_cancel(healthy, (), &cancel).unwrap();
    let _current = actor.arm_watchdog();
    stale.expire();
    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
    let outcome = cancelled.outcome().unwrap();
    assert!(matches!(outcome.result(), Err(error) if matches!(error.fault, Fault::Cancelled)));
    assert_eq!(next.outcome().unwrap().result().unwrap(), 42);
}

fn assert_watched_failure(error: &ExecutionError) {
    if EXECUTION_CANCELLATION {
        assert!(matches!(error.fault, Fault::Cancelled));
    } else {
        let Fault::Native(NativeFault::Host(ref cause)) = error.fault else {
            panic!("disabled execution checks must preserve the provider failure: {error:?}");
        };
        assert_eq!(cause.message(), "discard this provider error on timeout");
    }
    assert_eq!(
        error.location.as_ref().unwrap().function.declaration.name(),
        Some("watched")
    );
}

fn recorder(file: &SourceFile) -> ExecutableModule {
    let identity = file.module_identity().clone();
    let declaration = binding_id(&identity, "record").unwrap();
    ExecutableModule {
        identity,
        native_declarations: vec![NativeDeclaration {
            function: FnDecl {
                signature: FnSignatureCore {
                    name: "record".into(),
                    params: vec![Param {
                        name: "text".into(),
                        ty: Ty::builtin(BuiltinType::String),
                        mutable: false,
                    }],
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: Ty::builtin(BuiltinType::Unit),
                },
                implementation: CallableImplementation::Native(declaration.clone()),
                host_policy: Some(HostCallPolicy {
                    passing: vec![HostPassingStyle::SharedBorrow],
                    effects: HostFunctionEffects {
                        may_trap: true,
                        may_call_host_services: true,
                        may_mutate_host_state: true,
                        ..Default::default()
                    },
                }),
                method_policy: Default::default(),
            },
            declaration,
            callable_requirements: vec![],
            concrete_result: None,
        }],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    }
}
