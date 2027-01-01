use std::{
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use kagari::{
    CallbackRoot, Engine, NativeCtx, NativeFault, NativeRef, Program, RuntimeErrorKind,
    RuntimeLimits,
    advanced::{CancellationToken, ConversionLimits, ConversionStage},
};
use kagari_runtime::compact::gc_stress::Schedule;

use super::{Hooks, Inputs, OWNED, Read, Score, Transform, V1, V2, inputs};

fn drive<'call>(
    cx: &mut NativeCtx<'call, '_>,
    label: NativeRef<'call, str>,
    outer: CallbackRoot<(Vec<i32>,), Vec<i32>>,
) -> Result<i32, NativeFault> {
    let result = cx.call_callback(&outer, (vec![3],))?;
    assert_eq!(cx.string(&label)?, "outer");
    let [inner, seed] = result[..] else {
        panic!("unexpected outer result {result:?}");
    };
    Ok(inner + seed)
}

fn retry<'call>(
    cx: &mut NativeCtx<'call, '_>,
    label: NativeRef<'call, str>,
    inner: CallbackRoot<(Vec<i32>, u64), i32>,
) -> Result<i32, NativeFault> {
    let Err(NativeFault::Execution(error)) = cx.call_callback(&inner, (vec![5], 1)) else {
        panic!("expected the deepest frame to trap on the missing second element");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    assert_eq!(cx.string(&label)?, "inner");
    let value = cx.call_callback(&inner, (vec![5, 7], 1))?;
    assert_eq!(cx.string(&label)?, "inner");
    Ok(value)
}

#[test]
fn nested_trap_unwinds_only_the_grown_suffix_and_preserves_live_roots() -> kagari::Result<()> {
    let program = Engine::builder()
        .module("app", |m| {
            m.func_with_ctx("drive", drive)?;
            m.func_with_ctx("retry", retry)
        })?
        .build()?
        .compile(include_str!("../fixtures/sdk/callbacks/nested.kgr"))?;
    let run = program.bind::<(i32,), i32>("run")?;
    let attempts = program.bind::<(), i32>("attempts")?;
    let mut actor = program.actor();
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    // Both attempts commit their increment; only the retry sums the 64 live frames.
    let inner = (1..=64).sum::<i32>() + 7 + 3;
    assert_eq!(actor.call(run, (11,))?, inner + 22);
    let stats = actor.gc_stress_statistics().unwrap();
    assert!(stats.completed >= 64 && stats.minors > 0, "{stats:?}");
    assert_eq!(actor.call(attempts, ())?, 2);
    actor.collect_idle()?;
    assert_eq!(actor.call(run, (17,))?, inner + 34);
    assert_eq!(actor.call(attempts, ())?, 4);
    Ok(())
}

fn score(cx: &mut NativeCtx<'_, '_>, hook: Transform) -> Result<(), NativeFault> {
    let args = cx.actor_data_mut::<Option<Inputs>>()?.take().unwrap();
    match cx.call_callback(&hook, args) {
        Ok(result) => assert_eq!(
            result,
            Ok(Some(vec![Score { points: 42 }, Score { points: 20 }]))
        ),
        Err(NativeFault::Execution(error)) => {
            assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
            assert!(
                matches!(cx.check_cancel(), Err(NativeFault::Execution(prior)) if Arc::ptr_eq(&error, &prior))
            );
        }
        Err(error) => panic!("unexpected callback failure: {error}"),
    }
    Ok(())
}

#[test]
fn reentrant_owned_codecs_preserve_terminal_conversion_stage_and_effects() -> kagari::Result<()> {
    let program = Engine::builder()
        .module("app", |m| {
            m.value_type::<Score>()?;
            m.func_with_ctx("register", score)
        })?
        .with_conversion_limits(ConversionLimits {
            max_string_bytes: 4,
            ..Default::default()
        })
        .build()?
        .compile(OWNED)?;
    let install = program.bind::<(), ()>("install")?;
    let calls = program.bind::<(), i32>("calls")?;
    let mut actor = program.actor_with_data(None::<Inputs>);
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    for (limit, stage, committed) in [
        (
            Err("oversized".into()),
            ConversionStage::Input { index: 3 },
            0,
        ),
        (Ok(41), ConversionStage::Output, 1),
    ] {
        *actor.actor_data_mut::<Option<Inputs>>().unwrap() = Some(inputs(limit));
        let error = actor.call(install, ()).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        assert_eq!(error.conversion_stage(), Some(stage));
        assert_eq!(actor.call(calls, ())?, committed);
    }
    *actor.actor_data_mut::<Option<Inputs>>().unwrap() = Some(inputs(Ok(42)));
    actor.call(install, ())?;
    assert_eq!(actor.call(calls, ())?, 2);
    Ok(())
}

fn attempt(
    cx: &mut NativeCtx<'_, '_>,
    depth: i32,
    hook: CallbackRoot<(i32,), i32>,
) -> Result<i32, NativeFault> {
    let swallowed = cx.actor_data::<Arc<AtomicBool>>()?.clone();
    let result = cx.call_callback(&hook, (depth,));
    if depth == 0 {
        return result;
    }
    let Err(NativeFault::Execution(error)) = result else {
        panic!("expected a terminal failure, got {result:?}");
    };
    let expected = if depth < 0 {
        RuntimeErrorKind::Cancelled
    } else {
        RuntimeErrorKind::StackOverflow
    };
    assert_eq!(error.kind(), expected);
    // A healthy retry must not run, even before the provider returns its fake success.
    assert!(
        matches!(cx.call_callback(&hook, (0,)), Err(NativeFault::Execution(prior)) if Arc::ptr_eq(&error, &prior))
    );
    swallowed.store(true, Ordering::Relaxed);
    Ok(999)
}

#[test]
fn a_provider_cannot_swallow_cancellation_or_stack_exhaustion() -> kagari::Result<()> {
    let program = Engine::builder()
        .module("app", |m| {
            m.func_with_ctx("attempt", attempt)?;
            m.func("stop", |token: &CancellationToken| {
                token.cancel();
                token.check()?;
                Ok::<_, NativeFault>(())
            })
        })?
        .build()?
        .compile(include_str!("../fixtures/sdk/callbacks/terminal.kgr"))?;
    let run = program.bind::<(i32,), i32>("run")?;
    let effects = program.bind::<(), (i32, i32)>("effects")?;
    let limits = RuntimeLimits {
        max_stack_bytes: 8192,
        ..Default::default()
    };
    for (depth, expected) in [
        (-1, RuntimeErrorKind::Cancelled),
        (2048, RuntimeErrorKind::StackOverflow),
    ] {
        let swallowed = Arc::new(AtomicBool::new(false));
        let mut actor = program.actor_with_limits_and_data(limits, swallowed.clone());
        let cancel = CancellationToken::default();
        let error = actor.call_with_cancel(run, (depth,), &cancel).unwrap_err();
        assert_eq!(error.kind(), expected);
        assert!(swallowed.load(Ordering::Relaxed));
        assert_eq!(cancel.check().is_err(), depth < 0);
        assert_eq!(actor.call(effects, ())?, (1, 0));
        actor.collect_idle()?;
        assert_eq!(actor.call(run, (0,))?, 42);
        assert_eq!(actor.call(effects, ())?, (2, 1));
    }
    Ok(())
}

struct Turn {
    program: Program,
    saved: Option<Hooks>,
}

fn publish(
    cx: &mut NativeCtx<'_, '_>,
    _: i32,
    _: NativeRef<'_, str>,
    generated: CallbackRoot<(i32,), i32>,
    _: bool,
    named: Read,
) -> Result<(), NativeFault> {
    cx.actor_data::<Turn>()?.program.reload_source(V2).unwrap();
    assert_eq!(cx.call_callback(&generated, (4,))?, 11);
    assert_eq!(cx.call_callback(&named, ())?, 1);
    cx.actor_data_mut::<Turn>()?.saved = Some((generated, named));
    Ok(())
}

#[test]
fn publication_inside_a_provider_is_adopted_only_at_the_next_outer_call() -> kagari::Result<()> {
    let program = Engine::builder()
        .module("app", |m| m.func_with_ctx("register", publish))?
        .build()?
        .compile(V1)?;
    let mut actor = program.actor_with_data(Turn {
        program: program.clone(),
        saved: None,
    });
    actor.call(program.bind::<(i32,), ()>("install")?, (3,))?;
    let (generated, named) = actor
        .actor_data_mut::<Turn>()
        .unwrap()
        .saved
        .take()
        .unwrap();
    assert_eq!(actor.call_callback(&generated, (4,))?, 12);
    assert_eq!(actor.call_callback(&named, ())?, 2);
    assert_eq!(actor.call(program.bind::<(), i32>("calls")?, ())?, 2);
    Ok(())
}
