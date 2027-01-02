//! Dynamic pending providers use the same cold Future and task driver as typed providers.

use kagari::{Engine, Error, ValType};

#[test]
fn pending_descriptors_exclude_actor_leases_before_reserving_the_name() -> kagari::Result<()> {
    Engine::builder()
        .module("service", |module| {
            let callback = ValType::callback(&[], &ValType::Unit).unwrap();
            for (params, result) in [(vec![callback.clone()], ValType::Unit), (vec![], callback)] {
                assert!(matches!(
                    module.dynamic_pending_func(
                        "request",
                        &params,
                        result,
                        |_, _, _| unreachable!()
                    ),
                    Err(Error::Configuration(_))
                ));
            }
            module.dynamic_pending_func(
                "request",
                &[ValType::String],
                ValType::String,
                |_, _, _| unreachable!(),
            )
        })?
        .build()?;
    Ok(())
}

#[cfg(feature = "source")]
mod execution {
    use std::{
        sync::mpsc::{self, Receiver},
        thread,
    };

    use kagari::{
        DriveStatus, DynamicCompletion, Engine, Program, RuntimeErrorKind, ValType, Value,
        advanced::{
            CancellationToken, ConversionLimits, ConversionStage, FutureRoot, HostError, StringRoot,
        },
    };

    type Request = (Vec<Value>, CancellationToken, DynamicCompletion);

    fn service() -> kagari::Result<(Program, Receiver<Request>)> {
        let (send, requests) = mpsc::channel();
        let program = Engine::builder()
            .module("service", |module| {
                let text = send.clone();
                module.dynamic_pending_func(
                    "request",
                    &[
                        ValType::I8,
                        ValType::String,
                        ValType::Unit,
                        ValType::Char,
                        ValType::U64,
                    ],
                    ValType::String,
                    move |args, token, done| text.send((args, token, done)).unwrap(),
                )?;
                module.dynamic_pending_func("signal", &[], ValType::Unit, |args, _, done| {
                    assert!(args.is_empty());
                    assert!(done.complete(Value::Unit).unwrap());
                })?;
                module.dynamic_pending_func(
                    "number",
                    &[],
                    ValType::I32,
                    move |args, token, done| {
                        send.send((args, token, done)).unwrap();
                    },
                )
            })?
            .build()?
            .compile(include_str!("fixtures/embedding/async/dynamic-pending.kgr"))?;
        Ok((program, requests))
    }

    #[test]
    fn cold_string_snapshots_are_owned_and_retire_with_the_actor_wait() -> kagari::Result<()> {
        let (program, requests) = service()?;
        let cold = program.bind::<(StringRoot,), FutureRoot<StringRoot>>("cold")?;
        let receive = program.bind_async::<(FutureRoot<StringRoot>,), StringRoot>("receive")?;
        let mut actor = program.actor();
        let text = actor.root_string("a\0猫")?;
        actor = actor.with_conversion_limits(ConversionLimits {
            max_string_bytes: 4,
            ..Default::default()
        });
        let error = actor.call(cold, (&text,)).err().unwrap();
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        assert_eq!(
            error.conversion_stage(),
            Some(ConversionStage::Input { index: 1 })
        );
        actor = actor.with_conversion_limits(ConversionLimits::default());
        let input = actor.call(cold, (&text,))?;
        drop(text);
        actor.collect_idle()?;
        let task = actor.submit(receive, (&input,))?;
        drop(input);
        assert!(requests.try_recv().is_err());
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        let (args, token, done) = requests.try_recv().unwrap();
        assert!(
            matches!(args.as_slice(), [Value::I8(-8), Value::String(s), Value::Unit, Value::Char('猫'), Value::U64(u64::MAX)] if s == "a\0猫")
        );
        assert!(
            done.complete(Value::StringRoot(actor.root_string("lease")?))
                .is_err()
        );
        assert!(
            thread::spawn(move || done.complete(Value::String("reply 🐈".into())))
                .join()
                .unwrap()?
        );
        assert!(task.outcome().is_none());
        assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
        assert_eq!(
            actor.borrow(&task.outcome().unwrap().result().unwrap())?,
            "reply 🐈"
        );
        assert!(token.check().is_ok());

        for shutdown in [false, true] {
            let mut actor = program.actor();
            let text = actor.root_string("cancel")?;
            let input = actor.call(cold, (&text,))?;
            let task = actor.submit(receive, (&input,))?;
            assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
            let (_, token, done) = requests.try_recv().unwrap();
            if shutdown {
                drop(actor);
            } else {
                task.cancel();
                assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
            }
            assert_eq!(
                task.outcome().unwrap().result().unwrap_err().kind(),
                RuntimeErrorKind::Cancelled
            );
            assert!(token.check().is_err());
            assert!(!done.complete(Value::String("late".into()))?);
            assert!(!done.fail(HostError::new("late")));
            assert!(!done.cancel());
        }
        Ok(())
    }

    #[test]
    fn exact_scalar_replies_failure_and_cancellation_compete_once() -> kagari::Result<()> {
        let (program, requests) = service()?;
        let run = program.bind_async::<(), i32>("run")?;
        let mut actor = program.actor();
        let task = actor.submit(run, ())?;
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        let (_, _, done) = requests.try_recv().unwrap();
        assert_eq!(
            done.complete(Value::U32(42)).unwrap_err().kind(),
            RuntimeErrorKind::ArgumentTypeMismatch {
                index: 0,
                expected: ValType::I32,
                actual: ValType::U32,
            }
        );
        assert!(done.complete(Value::I32(42))?);
        assert!(!done.cancel());
        assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
        assert_eq!(task.outcome().unwrap().result().unwrap(), 42);

        let task = actor.submit(run, ())?;
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        let (_, _, done) = requests.try_recv().unwrap();
        assert!(done.fail(HostError::new("rejected")));
        assert!(!done.complete(Value::I32(1))?);
        assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
        let outcome = task.outcome().unwrap();
        let error = outcome.result().unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
        assert!(error.to_string().contains("rejected"));

        let task = actor.submit(run, ())?;
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        let (_, token, done) = requests.try_recv().unwrap();
        let (cancelled, completed) = thread::scope(|scope| {
            let cancel = scope.spawn(|| done.cancel());
            let reply = done.complete(Value::I32(-1)).unwrap();
            (cancel.join().unwrap(), reply)
        });
        assert_ne!(cancelled, completed);
        assert_eq!(token.check().is_err(), cancelled);
        assert!(!done.cancel());
        assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
        let outcome = task.outcome().unwrap();
        if cancelled {
            assert_eq!(
                outcome.result().unwrap_err().kind(),
                RuntimeErrorKind::Cancelled
            );
        } else {
            assert_eq!(outcome.result().unwrap(), -1);
        }
        Ok(())
    }
}
