use std::{num::NonZeroU64, sync::Arc};

use kagari::{
    CallbackRoot, Engine, NativeCtx, NativeFault, RuntimeErrorKind, RuntimeLimits, ValType, Value,
    advanced::{CancellationToken, ConversionLimits, StringRoot},
};
use kagari_runtime::compact::gc_stress::Schedule;

use super::{retain, stripped};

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
