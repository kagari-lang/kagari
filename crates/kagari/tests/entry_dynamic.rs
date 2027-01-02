#![cfg(feature = "source")]

use kagari::{
    Engine, RuntimeErrorKind, Value,
    advanced::{CancellationToken, ConversionLimits, ConversionStage, ReflectionAccessError},
};

#[test]
fn result_payloads_are_values_but_a_trap_fails_execution() -> kagari::Result<()> {
    let program = Engine::builder()
        .build()?
        .compile(include_str!("fixtures/embedding/entry-result.kgr"))?;
    let mut actor = program.actor();
    let cancel = CancellationToken::default();
    let ok = actor.run_entry()?;
    assert!(actor.entry_failure(&ok)?.is_none());
    assert!(matches!(
        actor.entry_dynamic(&ok, &cancel)?,
        Some((Value::I32(42), false))
    ));

    let err = actor.run_entry()?;
    let failure = actor.entry_failure(&err)?.expect("outer Err");
    let decoded = actor.entry_dynamic(&err, &cancel)?;
    drop(err);
    actor.collect_idle()?;
    assert!(matches!(decoded, Some((Value::String(s), true)) if s == "rejected"));
    assert_eq!(
        actor.borrow(&failure.payload.string_root().unwrap())?,
        "rejected"
    );
    assert!(
        actor
            .run_entry()
            .is_err_and(|e| e.kind() == RuntimeErrorKind::ScriptTrap)
    );
    Ok(())
}

#[test]
fn plain_string_checks_actor_cancellation_and_output_byte_limit() -> kagari::Result<()> {
    let program = Engine::builder()
        .build()?
        .compile(include_str!("fixtures/embedding/entry-string.kgr"))?;
    let mut actor = program.actor();
    let text = actor.run_entry()?;
    let cancel = CancellationToken::default();
    assert_eq!(
        program
            .actor()
            .entry_dynamic(&text, &cancel)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::StaleHandle
    );
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        actor.entry_dynamic(&text, &cancelled).unwrap_err().kind(),
        RuntimeErrorKind::Cancelled
    );
    let mut actor = actor.with_conversion_limits(ConversionLimits {
        max_string_bytes: 2,
        ..Default::default()
    });
    let Some((Value::StringRoot(root), false)) = actor.entry_dynamic_rooted(&text, &cancel)? else {
        panic!("expected a string lease")
    };
    assert_eq!(actor.borrow(&root)?, "猫");
    assert_eq!(
        program
            .actor()
            .entry_dynamic_rooted(&text, &cancel)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::StaleHandle
    );
    let error = actor.entry_dynamic(&text, &cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.conversion_stage(), Some(ConversionStage::Output));
    let mut actor = actor.with_conversion_limits(ConversionLimits::default());
    let decoded = actor.entry_dynamic(&text, &cancel)?;
    drop(text);
    actor.collect_idle()?;
    assert_eq!(actor.borrow(&root)?, "猫");
    drop(actor);
    assert!(matches!(decoded, Some((Value::String(s), false)) if s == "猫"));
    Ok(())
}

#[test]
fn only_the_outer_result_is_unwrapped() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let cancel = CancellationToken::default();
    let mut actor = engine
        .compile(include_str!("fixtures/sdk/cache-watch.kgr"))?
        .actor();
    let plain = actor.run_entry()?;
    assert!(matches!(
        actor.entry_dynamic(&plain, &cancel)?,
        Some((Value::I32(42), false))
    ));

    let mut actor = engine
        .compile(include_str!("fixtures/embedding/entry-nested.kgr"))?
        .actor();
    let nested = actor.run_entry()?;
    assert!(actor.entry_failure(&nested)?.is_none());
    assert!(actor.entry_dynamic(&nested, &cancel)?.is_none());
    Ok(())
}

#[test]
fn exported_struct_leases_outlive_the_result_and_stay_actor_local() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let bytes = engine.export_bytes(include_str!("fixtures/embedding/entry-struct.kgr"))?;
    let program = engine.load_bytes(&bytes)?;
    let cancel = CancellationToken::default();
    for mut actor in [program.actor(), program.fixed_actor()] {
        let result = actor.run_entry()?;
        assert_eq!(
            program
                .actor()
                .entry_dynamic(&result, &cancel)
                .unwrap_err()
                .kind(),
            RuntimeErrorKind::StaleHandle
        );
        let Some((Value::Struct(root), false)) = actor.entry_dynamic(&result, &cancel)? else {
            panic!("expected Ok(Counter)");
        };
        drop(result);
        actor.collect_idle()?;
        let count = root.bind_field::<i32>("count")?;
        assert_eq!(actor.get(&root, &count)?, 41);
        actor.set(&root, &count, 42)?;
        assert_eq!(actor.get(&root, &count)?, 42);

        let task = actor.start_entry()?;
        actor.drive_ready()?;
        let result = task.outcome().unwrap().result().unwrap();
        drop(task);
        let failure = actor.entry_failure(&result)?.expect("outer Err");
        let Some((Value::Struct(error), true)) = actor.entry_dynamic(&result, &cancel)? else {
            panic!("expected Err(Rejection)");
        };
        drop(result);
        actor.collect_idle()?;
        let code = error.bind_field::<i32>("code")?;
        assert!(!code.is_mutable());
        assert_eq!(actor.get(&error, &code)?, 9);
        let Some((Value::Struct(payload), false)) =
            actor.entry_dynamic(&failure.payload, &cancel)?
        else {
            panic!("expected plain Rejection");
        };
        assert_eq!(actor.get(&payload, &code)?, 9);
    }
    Ok(())
}

#[test]
fn later_exports_do_not_authorize_earlier_entry_results() -> kagari::Result<()> {
    let source = include_str!("fixtures/embedding/entry-private.kgr");
    let program = Engine::builder().build()?.compile(source)?;
    let mut actor = program.actor();
    let mut fixed = program.fixed_actor();
    let cancel = CancellationToken::default();
    let early = actor.run_entry()?;
    let old = actor.call_struct(&program.bind_struct::<()>("wrap")?, ())?;
    let queued = actor.start_entry()?;
    program.reload_source(&format!("{source}\npub use crate::hidden::Counter;"))?;
    actor.drive_ready()?;
    let current = actor.run_entry()?;
    let Some((Value::Struct(root), false)) = actor.entry_dynamic(&current, &cancel)? else {
        panic!("expected the newly exported Counter");
    };
    assert_eq!(actor.get(&root, &root.bind_field::<i32>("count")?)?, 7);
    assert!(matches!(
        actor.get_struct_field_dynamic_rooted(&old, "inner", &cancel),
        Err(ReflectionAccessError::Unsupported)
    ));
    let new = actor.call_struct(&program.bind_struct::<()>("wrap")?, ())?;
    let Value::Struct(inner) = actor.get_struct_field_dynamic_rooted(&new, "inner", &cancel)?
    else {
        panic!("expected newly exported nested Counter");
    };
    drop(new);
    actor.collect_idle()?;
    assert!(matches!(
        actor.get_struct_field_dynamic_rooted(&inner, "count", &cancel)?,
        Value::I32(11)
    ));
    let admitted = queued.outcome().unwrap().result().unwrap();
    assert!(actor.entry_dynamic(&early, &cancel)?.is_none());
    assert!(actor.entry_dynamic(&admitted, &cancel)?.is_none());
    let pinned = fixed.run_entry()?;
    assert!(fixed.entry_dynamic(&pinned, &cancel)?.is_none());
    Ok(())
}
