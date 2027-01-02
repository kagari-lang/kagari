//! The only editor capabilities available to scripts. No provider owns an actor.
use std::path::Path;

use kagari::{ActorData, CallbackRoot, Engine, NativeCtx, NativeFault, NativeRef};
use kagari_derive::KagariValue;

use crate::registry::Binding;

#[derive(Clone, Copy, KagariValue)]
pub(crate) struct Config {
    pub(crate) tabstop: i32,
    pub(crate) build_shortcut: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tabstop: 8,
            build_shortcut: true,
        }
    }
}

type Hook = CallbackRoot<(i32,), i32>;

// RuntimeLimits do not charge Rust-owned keys, request buffers or root leases.
pub(crate) const MAX_HOOKS: usize = 64;
pub(crate) const MAX_NAME_BYTES: usize = 128;

fn checked_name(name: &str) -> Result<&str, NativeFault> {
    if name.is_empty() || name.len() > MAX_NAME_BYTES {
        return Err(NativeFault::Failed("invalid editor binding name length"));
    }
    Ok(name)
}

#[derive(Default)]
pub(crate) struct PluginHooks {
    pub(crate) entries: Vec<(Binding, Hook)>,
    pub(crate) registering: bool,
    pub(crate) outbox: Option<Vec<(String, i32)>>,
}

fn register(cx: &mut NativeCtx<'_, '_>, key: Binding, hook: Hook) -> Result<(), NativeFault> {
    cx.check_cancel()?;
    let hooks = cx.actor_data_mut::<PluginHooks>()?;
    if !hooks.registering {
        return Err(NativeFault::Failed("register hooks only during setup"));
    }
    if hooks.entries.len() >= MAX_HOOKS {
        return Err(NativeFault::Failed("too many hooks for one plugin"));
    }
    if hooks.entries.iter().any(|(existing, _)| *existing == key) {
        return Err(NativeFault::Failed("duplicate plugin binding"));
    }
    hooks.entries.push((key, hook));
    Ok(())
}

fn on<'call>(
    cx: &mut NativeCtx<'call, '_>,
    name: NativeRef<'call, str>,
    hook: Hook,
) -> Result<(), NativeFault> {
    let name = checked_name(cx.string(&name)?)?.to_owned();
    register(cx, Binding::Event(name), hook)
}

fn command<'call>(
    cx: &mut NativeCtx<'call, '_>,
    name: NativeRef<'call, str>,
    hook: Hook,
) -> Result<(), NativeFault> {
    let name = checked_name(cx.string(&name)?)?.to_owned();
    register(cx, Binding::Command(name), hook)
}

fn shortcut<'call>(
    cx: &mut NativeCtx<'call, '_>,
    key: NativeRef<'call, str>,
    hook: Hook,
) -> Result<(), NativeFault> {
    let key = checked_name(cx.string(&key)?)?.to_owned();
    register(cx, Binding::Shortcut(key), hook)
}

fn run_command(
    ActorData(hooks): ActorData<&mut PluginHooks>,
    name: String,
    argument: i32,
) -> Result<(), NativeFault> {
    let requests = hooks.outbox.as_mut().ok_or(NativeFault::Failed(
        "run_command is only available during dispatch",
    ))?;
    if requests.len() >= 64 {
        return Err(NativeFault::Failed("too many commands in one callback"));
    }
    checked_name(&name)?;
    requests.push((name, argument));
    Ok(())
}

pub(crate) fn engine(cache: Option<&Path>) -> kagari::Result<Engine> {
    let mut builder = Engine::builder().module("editor", |m| {
        m.value_type::<Config>()?;
        m.func("default_config", Config::default)?;
        m.func_with_ctx("on", on)?;
        m.func_with_ctx("command", command)?;
        m.func_with_ctx("shortcut", shortcut)?;
        m.func("run_command", run_command)
    })?;
    if let Some(path) = cache {
        builder = builder.with_compile_cache_dir(path);
    }
    builder.build()
}
