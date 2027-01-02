use std::{num::NonZeroU64, slice, sync::Arc};

use kagari::{
    CallbackRoot, Engine, ExecutionError, NativeCtx, NativeFault, Program, RuntimeErrorKind,
    RuntimeLimits, ValType, Value,
    advanced::{CancellationToken, ConversionLimits, ConversionStage, StringRoot},
};
use kagari_runtime::compact::gc_stress::Schedule;

use super::{Player, V1, V2, retain, stripped, take};

const TEXT: &str = "rooted across callbacks and collection 🐈";

#[test]
fn dynamic_types_and_string_leases_survive_stripped_linking_and_gc() -> kagari::Result<()> {
    let owner = Arc::new(());
    let lifetime = Arc::downgrade(&owner);
    let engine = Engine::builder()
        .module("app", |m| {
            m.dynamic_func(
                "inspect",
                &[
                    ValType::I8,
                    ValType::I16,
                    ValType::Unit,
                    ValType::I32,
                    ValType::I64,
                    ValType::U8,
                    ValType::U16,
                    ValType::String,
                    ValType::U32,
                    ValType::U64,
                    ValType::Bool,
                    ValType::Char,
                    ValType::F32,
                    ValType::F64,
                ],
                ValType::Unit,
                move |cx, args| {
                    let _keep = &owner;
                    let [
                        Value::I8(-8),
                        Value::I16(-16),
                        Value::Unit,
                        Value::I32(-32),
                        Value::I64(-64),
                        Value::U8(8),
                        Value::U16(16),
                        Value::StringRoot(text),
                        Value::U32(32),
                        Value::U64(u64::MAX),
                        Value::Bool(true),
                        Value::Char('猫'),
                        Value::F32(1.25),
                        Value::F64(-2.5),
                    ] = args
                    else {
                        panic!("wrong dynamic arguments: {args:?}")
                    };
                    assert_eq!(cx.dynamic_string(text)?, TEXT);
                    Ok(Value::Unit)
                },
            )?;
            m.dynamic_func(
                "transform",
                &[ValType::I32, ValType::String],
                ValType::String,
                |cx, args| {
                    let [Value::I32(mode), Value::StringRoot(text)] = args else {
                        unreachable!()
                    };
                    match mode {
                        0 => Ok(Value::StringRoot(text.clone())),
                        1 => {
                            let root =
                                cx.dynamic_string_new("new string from a dynamic callback")?;
                            assert_eq!(cx.dynamic_string(text)?, TEXT);
                            Ok(Value::StringRoot(root))
                        }
                        2 => Ok(Value::String("owned".into())),
                        3 => {
                            let foreign = cx.actor_data::<StringRoot>()?.clone();
                            assert!(cx.dynamic_string(&foreign).is_err());
                            Ok(Value::StringRoot(foreign))
                        }
                        _ => Err(NativeFault::dynamic_host(format!("bad mode {mode}"))),
                    }
                },
            )
        })?
        .build()?;
    let bytes = stripped(
        &engine,
        "memory:///dynamic.kgr",
        include_str!("../fixtures/sdk/callbacks/dynamic.kgr"),
    )?;
    let program = engine.load_bytes(&bytes)?;
    drop(engine);
    let run = program.bind::<(i32, StringRoot), StringRoot>("run")?;
    let mut sibling = program.actor();
    let mut actor = program.actor_with_data(sibling.root_string(TEXT)?);
    drop(program);
    assert!(lifetime.upgrade().is_some());
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    let input = actor.root_string(TEXT)?;
    let forwarded = actor.call(run, (0, &input))?;
    drop(input);
    let fresh = actor.call(run, (1, &forwarded))?;
    actor.collect_idle()?;
    assert_eq!(actor.borrow(&fresh)?, "new string from a dynamic callback");
    let owned = actor.call(run, (2, &forwarded))?;
    assert_eq!(actor.borrow(&owned)?, "owned");
    assert_eq!(
        actor.call(run, (3, &forwarded)).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    let error = actor.call(run, (4, &forwarded)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert!(error.to_string().contains("bad mode 4"));
    drop(sibling);
    drop(actor);
    assert!(lifetime.upgrade().is_none());
    Ok(())
}

#[test]
fn retained_callbacks_follow_closure_and_named_reload_rules() -> kagari::Result<()> {
    let generated = ValType::callback(&[ValType::I32], &ValType::I32).unwrap();
    let named = ValType::callback(&[], &ValType::I32).unwrap();
    assert!(ValType::callback(slice::from_ref(&generated), &ValType::I32).is_none());
    assert!(ValType::callback(&[], &named).is_none());
    let program = Engine::builder()
        .module("app", |m| {
            assert!(
                m.dynamic_func("bad", &[], named.clone(), |_, _| Ok(Value::Unit))
                    .is_err()
            );
            m.dynamic_func(
                "register",
                &[
                    ValType::I32,
                    ValType::String,
                    generated.clone(),
                    ValType::Bool,
                    named.clone(),
                ],
                ValType::Unit,
                |cx, args| {
                    let [
                        Value::I32(7),
                        Value::StringRoot(label),
                        hook,
                        Value::Bool(true),
                        read,
                    ] = args
                    else {
                        panic!("unexpected arguments: {args:?}")
                    };
                    assert_eq!(cx.dynamic_string(label)?, "score");
                    retain(cx, (hook.clone(), read.clone()))?;
                    Ok(Value::Unit)
                },
            )
        })?
        .build()?
        .compile(V1)?;
    let install = program.bind::<(i32,), ()>("install")?;
    let mut actor = program.actor_with_data(None::<(Value, Value)>);
    let token = CancellationToken::default();
    let args = [Value::I32(4)];
    actor.call(install, (3,))?;
    let (old, read) = take::<(Value, Value)>(&mut actor);
    assert_eq!(old.ty(), generated);
    assert_eq!(read.ty(), named);
    actor.collect_idle()?;
    assert_eq!(
        program
            .actor()
            .call_dynamic_callback(&old, &args, &token)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_eq!(
        actor
            .call_dynamic_callback(&old, &[], &token)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ArgumentCountMismatch {
            expected: 1,
            actual: 0
        }
    );
    assert_eq!(
        actor
            .call_dynamic_callback(&old, &[Value::U32(4)], &token)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ArgumentTypeMismatch {
            index: 0,
            expected: ValType::I32,
            actual: ValType::U32
        }
    );
    assert_eq!(
        actor
            .call_dynamic_callback(&Value::Unit, &[], &token)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::InvalidHandle
    );
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        actor
            .call_dynamic_callback(&old, &args, &cancelled)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::Cancelled
    );
    assert_eq!(actor.call(program.bind::<(), i32>("calls")?, ())?, 0);
    assert!(matches!(
        actor.call_dynamic_callback(&old, &args, &token)?,
        Value::I32(11)
    ));
    program.reload_source(V2)?;
    assert!(matches!(
        actor.call_dynamic_callback(&old, &args, &token)?,
        Value::I32(12)
    ));
    assert!(matches!(
        actor.call_dynamic_callback(&read, &[], &token)?,
        Value::I32(2)
    ));
    actor.call(install, (3,))?;
    let (new, _) = take::<(Value, Value)>(&mut actor);
    actor.collect_idle()?;
    assert!(matches!(
        actor.call_dynamic_callback(&new, &args, &token)?,
        Value::I32(22)
    ));
    assert!(matches!(
        actor.call_dynamic_callback(&old, &args, &token)?,
        Value::I32(12)
    ));
    Ok(())
}

#[test]
fn rooted_callback_results_survive_reentry_and_collection() -> kagari::Result<()> {
    let hook = ValType::callback(&[ValType::String], &ValType::String).unwrap();
    let engine = Engine::builder()
        .module("app", |m| {
            m.dynamic_func(
                "invoke",
                &[hook.clone(), ValType::String],
                ValType::String,
                |cx, args| {
                    let [callback, Value::StringRoot(input)] = args else {
                        panic!("unexpected arguments: {args:?}")
                    };
                    if cx.dynamic_string(input)? == "limit" {
                        let error = cx.call_dynamic_callback(callback, &[Value::String("too long".into())]).unwrap_err();
                        assert!(matches!(error, NativeFault::Execution(e) if e.kind() == RuntimeErrorKind::ResourceLimitExceeded));
                        return Ok(Value::StringRoot(input.clone()));
                    }
                    let result = cx.call_dynamic_callback(callback, &args[1..])?;
                    let Value::StringRoot(text) = &result else {
                        panic!("expected rooted result")
                    };
                    assert_eq!(cx.dynamic_string(text)?, "hello 🐈");
                    Ok(result)
                },
            )
        })?
        .with_conversion_limits(ConversionLimits {
            max_string_bytes: 6,
            ..Default::default()
        })
        .build()?;
    let bytes = stripped(
        &engine,
        "memory:///dynamic-root.kgr",
        include_str!("../fixtures/sdk/callbacks/dynamic-root.kgr"),
    )?;
    let program = engine.load_bytes(&bytes)?;
    let make = program.function("make")?;
    let apply = program.function("apply")?;
    make.check_signature(&[ValType::String], &hook)?;
    apply.check_signature(&[hook, ValType::String], &ValType::String)?;
    let mut actor = program.actor();
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    let callback = actor.call_dynamic(&make, &[Value::String("hello ".into())])?;
    actor.collect_idle()?;
    let token = CancellationToken::default();
    let failure = actor
        .call_dynamic_rooted_with_cancel(
            &apply,
            &[callback.clone(), Value::String("limit".into())],
            &token,
        )
        .unwrap_err();
    assert_eq!(failure.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(
        failure.conversion_stage(),
        Some(ConversionStage::Input { index: 0 })
    );
    // The result is larger than the copy limit and must stay rooted on both paths.
    let nested = actor.call_dynamic_rooted_with_cancel(
        &apply,
        &[callback.clone(), Value::String("🐈".into())],
        &token,
    )?;
    actor.collect_idle()?;
    let Value::StringRoot(result) = actor.call_dynamic_callback(&callback, &[nested], &token)?
    else {
        panic!("expected rooted result")
    };
    drop(callback);
    actor.collect_idle()?;
    assert_eq!(actor.borrow(&result)?, "hello hello 🐈");
    assert!(actor.gc_stress_statistics().unwrap().completed > 0);
    Ok(())
}

const HOST_CALLBACKS: &str = include_str!("../fixtures/sdk/callbacks/dynamic-host.kgr");
const SCOPED: &str = "scoped Host capability cannot be retained";

#[track_caller]
fn host_failure(error: ExecutionError, message: &str) {
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure, "{error}");
    assert_eq!(error.to_string(), message);
}

fn player_program(source: &str) -> kagari::Result<Program> {
    Engine::builder()
        .module("app", |m| {
            m.host_type::<Player>()?;
            m.dynamic_func(
                "register",
                &[ValType::callback(&[], &ValType::I32).unwrap()],
                ValType::Unit,
                |cx, args| {
                    retain(cx, args[0].clone())?;
                    Ok(Value::Unit)
                },
            )
        })?
        .build()?
        .compile(source)
}

#[test]
fn scoped_capture_never_reaches_a_dynamic_provider() -> kagari::Result<()> {
    let program = player_program(include_str!("../fixtures/sdk/callbacks/scoped.kgr"))?;
    let escape = program.bind_scoped::<Player, (), ()>("escape")?;
    let snapshot = program.bind_scoped::<Player, (), ()>("snapshot")?;
    let mut actor = program.actor_with_data(None::<Value>);
    let mut player = Player { hp: 43 };
    let error = actor.scope_host(&escape, &mut player, ()).unwrap_err();
    host_failure(error, SCOPED);
    assert_eq!(player.hp, 42);
    assert!(actor.actor_data::<Option<Value>>().unwrap().is_none());
    actor.scope_host(&snapshot, &mut player, ())?;
    let hook = take::<Value>(&mut actor);
    actor.collect_idle()?;
    assert!(matches!(
        actor.call_dynamic_callback(&hook, &[], &CancellationToken::default())?,
        Value::I32(42)
    ));
    Ok(())
}

#[test]
fn dynamic_scoped_callbacks_are_rejected_only_at_export() -> kagari::Result<()> {
    let program = player_program(HOST_CALLBACKS)?;
    let id = program.dynamic_host_type::<Player>("app::Player")?;
    let mut actor = program.actor_with_data(None::<Value>);
    let mut player = Player { hp: 43 };
    let token = CancellationToken::default();
    for (name, hp) in [("capture", 42), ("install", 41)] {
        let error = actor
            .call_dynamic_scoped(&program.function(name)?, &id, &mut player, &[], &token)
            .unwrap_err();
        host_failure(error, SCOPED);
        // The same closure ran inside the loan before the attempted export.
        assert_eq!(player.hp, hp);
        assert!(actor.actor_data::<Option<Value>>().unwrap().is_none());
    }

    // Storage may outlive the scope, but cannot hide a scoped edge from a later export.
    actor.call_dynamic_scoped(&program.function("store")?, &id, &mut player, &[], &token)?;
    actor.collect_idle()?;
    for name in ["reader", "publish_saved"] {
        let error = actor
            .call_dynamic(&program.function(name)?, &[])
            .unwrap_err();
        host_failure(error, SCOPED);
        assert!(actor.actor_data::<Option<Value>>().unwrap().is_none());
    }
    assert_eq!(actor.call(program.bind::<(), i32>("reads")?, ())?, 2);
    Ok(())
}

#[test]
fn dynamic_callbacks_can_capture_revoked_durable_proxies_but_not_read_them() -> kagari::Result<()> {
    let program = player_program(HOST_CALLBACKS)?;
    let id = program.dynamic_host_type::<Player>("app::Player")?;
    let mut actor = program.actor_with_data(None::<Value>);
    let token = CancellationToken::default();
    let reads = program.bind::<(), i32>("reads")?;
    let reader = program.function("reader")?;
    let publish = program.function("publish_saved")?;
    let handle = actor.register_dynamic_host(&id, Player { hp: 42 })?;
    let proxy = Value::Host(actor.root_dynamic_host(&handle)?);
    actor.call_dynamic(&program.function("store")?, &[proxy])?;
    let returned = actor.call_dynamic(&reader, &[])?;
    actor.call_dynamic(&publish, &[])?;
    let retained = take::<Value>(&mut actor);
    actor.collect_idle()?;
    for hook in [&returned, &retained] {
        assert!(matches!(
            actor.call_dynamic_callback(hook, &[], &token)?,
            Value::I32(42)
        ));
    }
    actor.remove_dynamic_host(&handle)?;
    let replacement = actor.register_dynamic_host(&id, Player { hp: 99 })?;
    // Create fresh closures from the old script array, not a stale SDK argument.
    let revoked = actor.call_dynamic(&reader, &[])?;
    actor.call_dynamic(&publish, &[])?;
    let revoked_retained = take::<Value>(&mut actor);
    actor.collect_idle()?;
    assert_eq!(actor.call(reads, ())?, 2);
    for hook in [returned, retained, revoked, revoked_retained] {
        host_failure(
            actor.call_dynamic_callback(&hook, &[], &token).unwrap_err(),
            "stale Host capability",
        );
    }
    assert_eq!(actor.call(reads, ())?, 6);
    actor.remove_dynamic_host(&replacement)?;
    Ok(())
}

type Descend = CallbackRoot<(i32,), i32>;

fn attempt(cx: &mut NativeCtx<'_, '_>, args: &[Value]) -> Result<Value, NativeFault> {
    let [Value::I32(depth)] = args else {
        unreachable!()
    };
    let hook = cx.actor_data_mut::<Option<Descend>>()?.take().unwrap();
    let (failure, expected) = match depth {
        -1 => {
            cx.cancel().cancel();
            (
                cx.dynamic_check_cancel().unwrap_err(),
                RuntimeErrorKind::Cancelled,
            )
        }
        -2 => (
            cx.dynamic_string_new("too long").unwrap_err(),
            RuntimeErrorKind::ResourceLimitExceeded,
        ),
        -3 => return Ok(Value::U32(42)),
        0 => return cx.call_callback(&hook, (0,)).map(Value::I32),
        _ => (
            cx.call_callback(&hook, (*depth,)).unwrap_err(),
            RuntimeErrorKind::StackOverflow,
        ),
    };
    let NativeFault::Execution(first) = failure else {
        panic!("unexpected failure {failure}")
    };
    assert_eq!(first.kind(), expected);
    for retry in [
        cx.dynamic_check_cancel().unwrap_err(),
        cx.dynamic_string_new("ok").unwrap_err(),
        cx.call_callback(&hook, (0,)).unwrap_err(),
    ] {
        assert!(matches!(retry, NativeFault::Execution(prior) if Arc::ptr_eq(&first, &prior)));
    }
    Ok(Value::I32(999))
}

#[test]
fn dynamic_success_cannot_hide_terminal_failures_or_change_result_types() -> kagari::Result<()> {
    let program = Engine::builder()
        .module("app", |m| {
            m.func_with_ctx("retain", retain::<Descend>)?;
            m.dynamic_func("attempt", &[ValType::I32], ValType::I32, attempt)
        })?
        .with_conversion_limits(ConversionLimits {
            max_string_bytes: 4,
            ..Default::default()
        })
        .build()?
        .compile(include_str!(
            "../fixtures/sdk/callbacks/dynamic-terminal.kgr"
        ))?;
    let run = program.bind::<(i32,), i32>("run")?;
    let completed = program.bind::<(), i32>("completed")?;
    let mut actor = program.actor_with_limits_and_data(
        RuntimeLimits {
            max_stack_bytes: 8192,
            ..Default::default()
        },
        None::<Descend>,
    );
    for (depth, expected) in [
        (2048, RuntimeErrorKind::StackOverflow),
        (-1, RuntimeErrorKind::Cancelled),
        (-2, RuntimeErrorKind::ResourceLimitExceeded),
        (-3, RuntimeErrorKind::HostCallFailure),
    ] {
        let token = CancellationToken::default();
        assert_eq!(
            actor
                .call_with_cancel(run, (depth,), &token)
                .unwrap_err()
                .kind(),
            expected
        );
        assert_eq!(token.check().is_err(), depth == -1);
        assert_eq!(actor.call(completed, ())?, 0);
        actor.collect_idle()?;
    }
    assert_eq!(actor.call(run, (0,))?, 42);
    assert_eq!(actor.call(completed, ())?, 1);
    Ok(())
}
