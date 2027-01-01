//! Retaining a callback neither borrows its Host arguments nor extends their registrations.

#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::JitMode;
use kagari::{
    CallbackRoot, Engine, EngineBuilder, ExecutionError, HostRoot, ModuleBuilder, NativeCtx,
    NativeFault, Program, RuntimeErrorKind,
};
use kagari_derive::HostType;

use super::{Player, assert_import_mismatch, published_declarations, retain, stripped};

const SOURCE: &str = include_str!("../fixtures/sdk/callbacks/buffer.kgr");
const STALE: &str = "stale Host capability";
const SCOPED: &str = "scoped Host capability cannot be retained";

#[derive(HostType)]
struct Buffer {
    saves: i32,
}

type Save = CallbackRoot<(HostRoot<Buffer>,), ()>;
type Current = CallbackRoot<(), HostRoot<Buffer>>;

#[derive(Default)]
struct Hooks {
    save: Option<Save>,
    current: Option<Current>,
    pending: Option<HostRoot<Buffer>>,
}

fn on_save(cx: &mut NativeCtx<'_, '_>, hook: Save) -> Result<(), NativeFault> {
    cx.actor_data_mut::<Hooks>()?.save = Some(hook);
    Ok(())
}

fn on_current(cx: &mut NativeCtx<'_, '_>, hook: Current) -> Result<(), NativeFault> {
    cx.actor_data_mut::<Hooks>()?.current = Some(hook);
    Ok(())
}

fn fetch(cx: &mut NativeCtx<'_, '_>) -> Result<(), NativeFault> {
    let current = cx.actor_data::<Hooks>()?.current.clone().unwrap();
    let buffer = cx.call_callback(&current, ())?;
    cx.actor_data_mut::<Hooks>()?.pending = Some(buffer);
    Ok(())
}

fn deliver(cx: &mut NativeCtx<'_, '_>) -> Result<(), NativeFault> {
    let hooks = cx.actor_data_mut::<Hooks>()?;
    let save = hooks.save.clone().unwrap();
    let buffer = hooks.pending.take().unwrap();
    cx.call_callback(&save, (&buffer,))
}

fn services(m: &mut ModuleBuilder) -> kagari::Result<()> {
    // Both schemas are present even in the mismatch controls. Only a nested type changes.
    m.host_type::<Buffer>()?;
    m.host_type::<Player>()?;
    m.func_with_ctx("fetch", fetch)?;
    m.func_with_ctx("deliver", deliver)
}

fn buffers(builder: EngineBuilder) -> kagari::Result<Engine> {
    builder
        .module("app", |m| {
            services(m)?;
            m.func_with_ctx("on_save", on_save)?;
            m.func_with_ctx("on_current", on_current)
        })?
        .build()
}

#[track_caller]
fn host_failure<T>(result: Result<T, ExecutionError>, message: &str) {
    let Err(error) = result else {
        panic!("expected {message}");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure, "{error}");
    assert_eq!(error.to_string(), message);
}

fn exercise(program: &Program, jit: bool) -> kagari::Result<()> {
    let install = program.bind::<(HostRoot<Buffer>, i32), ()>("install")?;
    let refresh = program.bind::<(), ()>("refresh")?;
    let flush = program.bind::<(HostRoot<Buffer>,), i32>("flush")?;
    let effects = program.bind::<(), (i32, i32)>("effects")?;
    let mut actor = program.actor_with_data(Hooks::default());
    let registration = actor.register_host(Buffer { saves: 32 })?;
    let original = actor.root_host(&registration)?;
    let before = actor.jit_entries();
    actor.call(install, (&original, 5))?;
    assert_eq!(actor.jit_entries() - before, u64::from(jit));
    drop(original);
    actor.collect_idle()?;
    let hooks = actor.actor_data::<Hooks>().unwrap();
    let current = hooks.current.clone().unwrap();
    let save = hooks.save.clone().unwrap();
    assert_eq!(actor.call(effects, ())?, (0, 0));

    actor.start_backend_observation();
    let before = actor.jit_entries();
    let alias = actor.call_callback(&current, ())?;
    actor.call_callback(&save, (&alias,))?;
    assert_eq!(actor.read_host(&registration, |b| b.saves)?, 37);
    actor.call(refresh, ())?;
    actor.collect_idle()?;
    assert_eq!(actor.call(flush, (&alias,))?, 5);
    // Two outer callbacks, two script entries and two reentrant callbacks.
    let counts = actor.take_backend_observation().unwrap();
    let expected = if jit { (0, 6, 0) } else { (6, 0, 0) };
    assert_eq!((counts.interpreted, counts.jit, counts.aot), expected);
    assert_eq!(actor.jit_entries() - before, expected.1);
    assert_eq!(actor.read_host(&registration, |b| b.saves)?, 42);
    assert_eq!(actor.call(effects, ())?, (2, 2));

    // Revoke after a successful fetch, before either invocation route consumes its proxy.
    actor.call(refresh, ())?;
    actor.remove_host(&registration)?;
    let replacement = actor.register_host(Buffer { saves: 100 })?;
    let live = actor.root_host(&replacement)?;
    actor.collect_idle()?;
    host_failure(actor.call_callback(&save, (&alias,)), STALE);
    host_failure(actor.call(flush, (&live,)), STALE);
    assert!(actor.actor_data::<Hooks>().unwrap().pending.is_none());
    assert_eq!(actor.call(effects, ())?, (3, 2));

    // Returning a revoked capture fails at transfer, after the lookup's effect.
    host_failure(actor.call_callback(&current, ()), STALE);
    assert_eq!(actor.call(effects, ())?, (4, 2));
    host_failure(actor.call(refresh, ()), STALE);
    assert!(actor.actor_data::<Hooks>().unwrap().pending.is_none());
    assert_eq!(actor.call(effects, ())?, (5, 2));
    assert_eq!(actor.read_host(&replacement, |b| b.saves)?, 100);
    actor.call_callback(&save, (&live,))?;
    assert_eq!(actor.read_host(&replacement, |b| b.saves)?, 105);
    actor.remove_host(&replacement)?;
    Ok(())
}

#[test]
fn durable_host_callbacks_validate_each_outer_and_reentrant_transfer() -> kagari::Result<()> {
    exercise(&buffers(Engine::builder())?.compile(SOURCE)?, false)
}

#[cfg(all(feature = "jit", not(target_family = "wasm")))]
#[test]
fn jit_host_callbacks_observe_mutations_and_revocation() -> kagari::Result<()> {
    let engine = buffers(Engine::builder().with_jit(JitMode::Eager))?;
    exercise(&engine.compile(SOURCE)?, true)
}

#[test]
fn host_signatures_do_not_let_scoped_captures_escape() -> kagari::Result<()> {
    let program = buffers(Engine::builder())?.compile(SOURCE)?;
    let escape = program.bind_scoped::<Buffer, (), ()>("escape")?;
    let install = program.bind_scoped::<Buffer, (i32,), ()>("install")?;
    let mut actor = program.actor_with_data(Hooks::default());
    let mut lent = Buffer { saves: 41 };
    host_failure(actor.scope_host(&escape, &mut lent, ()), SCOPED);
    assert_eq!(lent.saves, 42);
    host_failure(actor.scope_host(&install, &mut lent, (5,)), SCOPED);
    let hooks = actor.actor_data::<Hooks>().unwrap();
    assert!(hooks.save.is_none() && hooks.current.is_none());
    Ok(())
}

#[test]
fn published_host_callback_signatures_type_check_the_buffer_plugin() -> kagari::Result<()> {
    let app = published_declarations(&buffers(Engine::builder())?, "buffer", SOURCE)?;
    for declaration in [
        "pub host struct Buffer {",
        "pub native fn on_save(arg0: fn(Buffer) -> ());",
        "pub native fn on_current(arg0: fn() -> Buffer);",
    ] {
        assert!(app.lines().any(|line| line == declaration), "{app}");
    }
    Ok(())
}

#[test]
fn stripped_host_callbacks_require_exact_parameter_and_result_identities() -> kagari::Result<()> {
    let producer = buffers(Engine::builder())?;
    let bytes = stripped(&producer, "memory:///buffer.kgr", SOURCE)?;
    let consumer = buffers(Engine::builder())?;
    exercise(&consumer.load_bytes(&bytes)?, false)?;

    let wrong_input = Engine::builder()
        .module("app", |m| {
            services(m)?;
            m.func_with_ctx("on_save", retain::<CallbackRoot<(HostRoot<Player>,), ()>>)?;
            m.func_with_ctx("on_current", on_current)
        })?
        .build()?;
    assert_import_mismatch(&producer, &wrong_input, &bytes, "on_save");
    let wrong_result = Engine::builder()
        .module("app", |m| {
            services(m)?;
            m.func_with_ctx("on_save", on_save)?;
            m.func_with_ctx("on_current", retain::<CallbackRoot<(), HostRoot<Player>>>)
        })?
        .build()?;
    assert_import_mismatch(&producer, &wrong_result, &bytes, "on_current");
    Ok(())
}
