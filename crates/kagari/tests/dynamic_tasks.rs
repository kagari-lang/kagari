#![cfg(feature = "source")]

use std::sync::mpsc;

use kagari::{
    Completion, DriveStatus, Engine, Error, RuntimeErrorKind, ValType, Value,
    advanced::{BindError, CancellationToken, ConversionLimits},
};

const SOURCE: &str = include_str!("fixtures/embedding/async/dynamic-task.kgr");

#[test]
fn binding_and_admission_check_mode_and_arguments_before_factory_effects() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let bytes = engine.export_bytes(SOURCE)?;
    let program = engine.load_bytes(&bytes)?;
    assert!(program.try_async_function("missing")?.is_none());
    assert!(matches!(
        program.try_async_function("missing::"),
        Err(Error::Bind(BindError::Path(_)))
    ));
    for binding in [
        program.try_async_function("calls"),
        program.try_async_function("nested"),
        program.try_function("factory"),
    ] {
        assert!(matches!(binding, Err(Error::Bind(BindError::Signature))));
    }
    let factory = program.try_async_function("factory")?.unwrap();
    let calls = program.function("calls")?;
    assert!(factory.is_async());
    assert!(!calls.is_async());
    factory.check_signature(&[ValType::I32], &ValType::I32)?;
    let mut actor = program.actor();
    let mut peer = program.fixed_actor();
    let args = [Value::I32(2)];
    let admit = CancellationToken::default();
    assert_eq!(
        actor.call_dynamic(&factory, &args).unwrap_err().kind(),
        RuntimeErrorKind::InvalidHandle
    );
    assert_eq!(
        actor
            .submit_dynamic_with_cancel(&calls, &[], &admit)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::InvalidHandle
    );
    assert_eq!(
        engine
            .load_bytes(&bytes)?
            .actor()
            .submit_dynamic_with_cancel(&factory, &args, &admit)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::InvalidHandle
    );
    assert_eq!(
        actor
            .submit_dynamic_with_cancel(&factory, &[], &admit)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ArgumentCountMismatch {
            expected: 1,
            actual: 0
        }
    );
    assert!(matches!(
        actor
            .submit_dynamic_with_cancel(&factory, &[Value::U32(2)], &admit)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ArgumentTypeMismatch {
            index: 0,
            expected: ValType::I32,
            actual: ValType::U32
        }
    ));
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        actor
            .submit_dynamic_with_cancel(&factory, &args, &cancelled)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::Cancelled
    );
    assert!(matches!(actor.call_dynamic(&calls, &[])?, Value::I32(0)));
    let task = actor.submit_dynamic_with_cancel(&factory, &args, &admit)?;
    admit.cancel();
    assert!(matches!(actor.call_dynamic(&calls, &[])?, Value::I32(1)));
    assert!(!task.is_ready());
    assert!(actor.read_dynamic_task(&task)?.is_none());
    assert_eq!(
        peer.read_dynamic_task(&task).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    assert!(task.is_ready());
    task.cancel();
    assert_eq!(
        peer.read_dynamic_task(&task).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert!(matches!(
        actor.read_dynamic_task(&task)?,
        Some(Value::I32(42))
    ));
    assert!(matches!(actor.call_dynamic(&calls, &[])?, Value::I32(1)));
    Ok(())
}

#[test]
fn completed_leases_survive_gc_and_failures_keep_their_location() -> kagari::Result<()> {
    let program = Engine::builder().build()?.compile(SOURCE)?;
    let mut actor = program.fixed_actor();
    let cancel = CancellationToken::default();
    let echo = program.async_function("echo")?;
    let text = actor.submit_dynamic_with_cancel(&echo, &[Value::String("猫".into())], &cancel)?;
    let make = program.async_function("make")?;
    let counter = actor.submit_dynamic_with_cancel(&make, &[], &cancel)?;
    let failed = actor.submit_dynamic_with_cancel(
        &program.async_function("factory")?,
        &[Value::I32(0)],
        &cancel,
    )?;
    actor.collect_idle()?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    actor.collect_idle()?;
    assert!(failed.is_ready());
    assert_eq!(
        program
            .actor()
            .read_dynamic_task(&failed)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::StaleHandle
    );
    for _ in 0..2 {
        let error = actor.read_dynamic_task(&failed).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert!(error.location().is_some());
    }
    let mut actor = actor.with_conversion_limits(ConversionLimits {
        max_string_bytes: 1,
        ..Default::default()
    });
    let Some(Value::StringRoot(root)) = actor.read_dynamic_task(&text)? else {
        panic!("expected a rooted string")
    };
    let Some(Value::Struct(first)) = actor.read_dynamic_task(&counter)? else {
        panic!("expected a public struct")
    };
    let field = first.bind_field::<i32>("count")?;
    assert_eq!(actor.get(&first, &field)?, 41);
    actor.set(&first, &field, 42)?;
    let Some(Value::Struct(second)) = actor.read_dynamic_task(&counter)? else {
        panic!("expected the cached struct")
    };
    drop((text, counter, first));
    actor.collect_idle()?;
    assert_eq!(actor.borrow(&root)?, "猫");
    assert_eq!(actor.get(&second, &field)?, 42);
    Ok(())
}

#[test]
fn parked_tasks_cancel_and_complete_independently() -> kagari::Result<()> {
    let (send, requests) = mpsc::channel();
    let program = Engine::builder()
        .module("test::async_sdk", |m| {
            m.pending_func(
                "request",
                move |done: Completion<i32>, cancel: CancellationToken, tag: i32| {
                    send.send((tag, cancel, done)).unwrap();
                    Ok(())
                },
            )
        })?
        .build()?
        .compile(include_str!("fixtures/embedding/async/debugger.kgr"))?;
    let work = program.async_function("work")?;
    let mut actor = program.actor();
    let admit = CancellationToken::default();
    let left = actor.submit_dynamic_with_cancel(&work, &[Value::I32(10)], &admit)?;
    let right = actor.submit_dynamic_with_cancel(&work, &[Value::I32(20)], &admit)?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    let (a, cancelled, abandoned) = requests.try_recv().unwrap();
    let (b, active, done) = requests.try_recv().unwrap();
    assert_eq!((a, b), (10, 20));
    admit.cancel();
    left.cancel();
    assert!(!left.is_ready());
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    assert!(left.is_ready());
    assert_eq!(
        actor.read_dynamic_task(&left).unwrap_err().kind(),
        RuntimeErrorKind::Cancelled
    );
    assert!(cancelled.check().is_err());
    assert!(!abandoned.complete(1)?);
    assert!(active.check().is_ok());
    assert!(actor.read_dynamic_task(&right)?.is_none());
    assert!(done.complete(41)?);
    assert!(!right.is_ready());
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    assert!(matches!(
        actor.read_dynamic_task(&right)?,
        Some(Value::I32(42))
    ));
    Ok(())
}

#[test]
fn host_results_recheck_authority_on_every_read_and_reject_scoped_loans() -> kagari::Result<()> {
    let program = Engine::builder()
        .module("game", |m| {
            m.dynamic_host_type::<i32>("Player", vec![])?;
            m.dynamic_host_type::<i32>("Other", vec![])
        })?
        .build()?
        .compile(include_str!(
            "fixtures/embedding/async/dynamic-task-host.kgr"
        ))?;
    let player = program.dynamic_host_type::<i32>("game::Player")?;
    let other = program.dynamic_host_type::<i32>("game::Other")?;
    let retain = program.async_function("retain")?;
    let mut actor = program.actor();
    let cancel = CancellationToken::default();
    assert_eq!(
        actor
            .call_dynamic_scoped(&retain, &player, &mut 1, &[], &cancel)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::InvalidHandle
    );
    let wrong = actor.register_dynamic_host(&other, 2)?;
    let args = [Value::Host(actor.root_dynamic_host(&wrong)?)];
    assert!(matches!(
        actor
            .submit_dynamic_with_cancel(&retain, &args, &cancel)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ArgumentTypeMismatch { index: 0, .. }
    ));
    let handle = actor.register_dynamic_host(&player, 3)?;
    let args = [Value::Host(actor.root_dynamic_host(&handle)?)];
    let task = actor.submit_dynamic_with_cancel(&retain, &args, &cancel)?;
    drop(args);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    let alias = actor.read_dynamic_task(&task)?.unwrap();
    assert_eq!(alias.ty(), ValType::Host(player.ty().clone()));
    actor.remove_dynamic_host(&handle)?;
    let replacement = actor.register_dynamic_host(&player, 4)?;
    let error = actor.read_dynamic_task(&task).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert_eq!(error.to_string(), "stale Host capability");
    assert_eq!(
        actor
            .submit_dynamic_with_cancel(&retain, &[alias], &cancel)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::InvalidHandle
    );
    actor.remove_dynamic_host(&replacement)?;
    actor.remove_dynamic_host(&wrong)?;
    Ok(())
}
