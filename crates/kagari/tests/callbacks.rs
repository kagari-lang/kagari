//! Retain script function values in actor data and invoke them from the host.
#![cfg(feature = "source")]

#[path = "callbacks/dynamic.rs"]
mod dynamic;
#[path = "callbacks/host.rs"]
mod host;
#[path = "callbacks/reentry.rs"]
mod reentry;

use std::{fs, path::Path, process};

use kagari::{
    CallbackRoot, Engine, Error, NativeCtx, NativeFault, NativeRef, Program, Runtime,
    RuntimeErrorKind,
    advanced::{CancellationToken, ConversionLimits, ConversionStage, LinkError, SourceSession},
    engine::source::export,
    module::HostContract,
};
use kagari_analyzer::workspace::EditorWorkspace;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_derive::{HostType, KagariValue};
use kagari_runtime::compact::NativeLinkFault;
use kagari_source::source::SourceFile;

const V1: &str = include_str!("fixtures/sdk/callbacks/v1.kgr");
const V2: &str = include_str!("fixtures/sdk/callbacks/v2.kgr");
const OWNED: &str = include_str!("fixtures/sdk/callbacks/owned.kgr");

type Read = CallbackRoot<(), i32>;
type Hooks = (CallbackRoot<(i32,), i32>, Read);

fn retain<T: Send + 'static>(cx: &mut NativeCtx<'_, '_>, value: T) -> Result<(), NativeFault> {
    let slot = cx.actor_data_mut::<Option<T>>()?;
    assert!(slot.replace(value).is_none());
    Ok(())
}

fn take<T: Send + 'static>(actor: &mut Runtime) -> T {
    actor.actor_data_mut::<Option<T>>().unwrap().take().unwrap()
}

fn register<'call>(
    cx: &mut NativeCtx<'call, '_>,
    id: i32,
    label: NativeRef<'call, str>,
    generated: CallbackRoot<(i32,), i32>,
    enabled: bool,
    named: Read,
) -> Result<(), NativeFault> {
    assert_eq!((id, cx.string(&label)?, enabled), (7, "score", true));
    retain(cx, (generated, named))
}

fn hooks() -> kagari::Result<Program> {
    Engine::builder()
        .module("app", |m| m.func_with_ctx("register", register))?
        .build()?
        .compile(V1)
}

#[test]
fn mixed_ordinals_preserve_captures_but_do_not_authorize_sibling_calls() -> kagari::Result<()> {
    let program = hooks()?;
    let install = program.bind::<(i32,), ()>("install")?;
    let calls = program.bind::<(), i32>("calls")?;
    let mut owner = program.actor_with_data(None::<Hooks>);
    let mut sibling = program.actor_with_data(None::<Hooks>);
    owner.call(install, (3,))?;
    sibling.call(install, (1,))?;
    let (generated, named) = take::<Hooks>(&mut owner);
    let (local, _) = take::<Hooks>(&mut sibling);
    owner.collect_idle()?;
    let error = sibling.call_callback(&generated, (4,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::StaleHandle);
    assert_eq!(sibling.call(calls, ())?, 0);
    assert_eq!(sibling.call_callback(&local, (4,))?, 31);
    assert_eq!(owner.call(calls, ())?, 0);
    assert_eq!(owner.call_callback(&generated, (4,))?, 11);
    assert_eq!(owner.call_callback(&named, ())?, 1);
    Ok(())
}

#[test]
fn outer_calls_observe_cancellation_and_consume_the_watchdog_once() -> kagari::Result<()> {
    let program = hooks()?;
    let mut actor = program.actor_with_data(None::<Hooks>);
    actor.call(program.bind::<(i32,), ()>("install")?, (3,))?;
    let (hook, _) = take::<Hooks>(&mut actor);
    let cancel = CancellationToken::default();
    cancel.cancel();
    let error = actor
        .call_callback_with_cancel(&hook, (4,), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    actor.arm_watchdog().expire();
    let error = actor.call_callback(&hook, (4,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    let fresh = CancellationToken::default();
    assert_eq!(actor.call_callback_with_cancel(&hook, (4,), &fresh)?, 11);
    assert_eq!(actor.call(program.bind::<(), i32>("calls")?, ())?, 1);
    Ok(())
}

#[test]
fn reload_keeps_the_closure_body_but_updates_inner_calls_and_named_values() -> kagari::Result<()> {
    let program = hooks()?;
    let install = program.bind::<(i32,), ()>("install")?;
    let mut actor = program.actor_with_data(None::<Hooks>);
    actor.call(install, (3,))?;
    let (old, named) = take::<Hooks>(&mut actor);
    assert_eq!(actor.call_callback(&old, (4,))?, 11);
    assert_eq!(actor.call_callback(&named, ())?, 1);

    program.reload_source(V2)?;
    // The callback itself must adopt the publication, before any named entry.
    assert_eq!(actor.call_callback(&old, (4,))?, 12);
    assert_eq!(actor.call_callback(&named, ())?, 2);
    actor.call(install, (3,))?;
    let (new, _) = take::<Hooks>(&mut actor);
    actor.collect_idle()?;
    assert_eq!(actor.call_callback(&new, (4,))?, 22);
    assert_eq!(actor.call_callback(&old, (4,))?, 12);
    Ok(())
}

#[derive(Debug, PartialEq, KagariValue)]
struct Score {
    points: i32,
}

type Inputs = (Score, Vec<i32>, Option<i32>, Result<i32, String>);
type Output = Result<Option<Vec<Score>>, String>;
type Transform = CallbackRoot<Inputs, Output>;

fn scores() -> kagari::Result<Engine> {
    Engine::builder()
        .module("app", |m| {
            m.value_type::<Score>()?;
            m.func_with_ctx("register", retain::<Transform>)
        })?
        .build()
}

fn inputs(limit: Result<i32, String>) -> Inputs {
    (Score { points: 20 }, vec![9, 10], Some(3), limit)
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn non_clone_carriers_allow_thread_safe_leases_even_after_actor_drop() -> kagari::Result<()> {
    fn assert_lease<T: Clone + Send + Sync + 'static>() {}

    assert_lease::<Transform>();
    let program = scores()?.compile(OWNED)?;
    let mut actor = program.actor_with_data(None::<Transform>);
    actor.call(program.bind::<(), ()>("install")?, ())?;
    let hook = actor
        .actor_data::<Option<Transform>>()
        .unwrap()
        .as_ref()
        .unwrap();
    let copy = std::thread::scope(|scope| scope.spawn(|| hook.clone()).join().unwrap());
    actor.collect_idle()?;
    assert_eq!(
        actor.call_callback(&copy, inputs(Ok(42)))?,
        Ok(Some(vec![Score { points: 42 }, Score { points: 20 }]))
    );
    // One lease still lives in actor data when the actor tears down its heap.
    drop(actor);
    std::thread::spawn(move || {
        let last = copy.clone();
        drop(copy);
        drop(last);
    })
    .join()
    .unwrap();
    Ok(())
}

#[test]
fn owned_conversion_errors_distinguish_skipped_calls_from_completed_effects() -> kagari::Result<()>
{
    let program = scores()?.compile(OWNED)?;
    let calls = program.bind::<(), i32>("calls")?;
    let mut actor = program
        .actor_with_data(None::<Transform>)
        .with_conversion_limits(ConversionLimits {
            max_string_bytes: 4,
            ..Default::default()
        });
    actor.call(program.bind::<(), ()>("install")?, ())?;
    let hook = take::<Transform>(&mut actor);
    let error = actor
        .call_callback(&hook, inputs(Err("oversized".into())))
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(
        error.conversion_stage(),
        Some(ConversionStage::Input { index: 3 })
    );
    assert_eq!(actor.call(calls, ())?, 0);
    let error = actor.call_callback(&hook, inputs(Ok(41))).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.conversion_stage(), Some(ConversionStage::Output));
    assert_eq!(actor.call(calls, ())?, 1);
    actor.collect_idle()?;
    assert_eq!(
        actor.call_callback(&hook, inputs(Err("stop".into())))?,
        Err("stop".into())
    );
    let zero = (Score { points: 0 }, vec![0, 0], None, Ok(0));
    assert_eq!(actor.call_callback(&hook, zero)?, Ok(None));
    assert_eq!(actor.call(calls, ())?, 3);
    Ok(())
}

fn published_declarations(engine: &Engine, name: &str, caller: &str) -> kagari::Result<String> {
    let project = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("host-callbacks-{name}-{}", process::id()));
    fs::create_dir_all(&project)?;
    let path = project.join("main.kgr");
    fs::write(&path, caller)?;
    fs::write(
        project.join("Kagari.toml"),
        "declarations_dir='editor'\n[package]\nname='rules'\nversion='1.0.0'\nroot='main.kgr'\n[dependencies]\napp={host='app'}\n",
    )?;
    let directory = project.join("editor");
    engine.export_declarations(&directory)?;
    let cancel = CancellationToken::default();
    let mut editor = EditorWorkspace::from_disk(&project, &cancel).unwrap();
    let file = editor
        .open(path.to_str().unwrap(), caller.to_owned())
        .unwrap();
    let view = editor.analyze(&cancel).unwrap();
    view.check_program(file, &cancel).unwrap();
    Ok(fs::read_to_string(directory.join("app.kgr"))?)
}

#[test]
fn published_callback_declarations_type_check_the_original_caller() -> kagari::Result<()> {
    let app = published_declarations(&scores()?, "scores", OWNED)?;
    assert_eq!(
        app.lines()
            .find(|line| line.starts_with("pub native fn register(")),
        Some(concat!(
            "pub native fn register(arg0: fn(Score, [i32], core::option::Option<i32>, ",
            "core::result::Result<i32, alloc::string::String>) -> ",
            "core::result::Result<core::option::Option<[Score]>, alloc::string::String>);"
        ))
    );

    Ok(())
}

fn stripped(producer: &Engine, uri: &str, caller: &str) -> kagari::Result<Vec<u8>> {
    let cancel = CancellationToken::default();
    let encoded = producer.host_contract().unwrap().to_bytes(&cancel)?;
    let contract = HostContract::from_bytes(&encoded, &cancel)?;
    let mut compiler = SourceSession::core(None, &cancel)?;
    compiler.bind_host_contract("app", contract, &cancel)?;
    let checked = compiler.compile_source(SourceFile::new(uri, caller))?;
    let bytes = export(&checked, Default::default())?.to_bytes(&cancel)?;
    assert!(
        CompactArtifact::from_bytes(&bytes, &cancel)?
            .source_package()
            .is_none()
    );

    Ok(bytes)
}

#[track_caller]
fn assert_import_mismatch(producer: &Engine, other: &Engine, bytes: &[u8], name: &str) {
    assert_ne!(
        producer.registered_modules_fingerprint(),
        other.registered_modules_fingerprint()
    );
    let Err(Error::Link(error)) = other.load_bytes(bytes) else {
        panic!("expected a link failure after changing the callback signature of {name}");
    };
    assert!(
        matches!(&*error, LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch } if declaration.name() == Some(name)),
        "{error:?}"
    );
}

#[test]
fn stripped_caller_requires_the_exact_nested_callback_signature() -> kagari::Result<()> {
    let producer = scores()?;
    let bytes = stripped(&producer, "memory:///scores.kgr", OWNED)?;
    let program = scores()?.load_bytes(&bytes)?;
    let mut actor = program.actor_with_data(None::<Transform>);
    actor.call(program.bind::<(), ()>("install")?, ())?;
    let hook = take::<Transform>(&mut actor);
    assert_eq!(
        actor.call_callback(&hook, inputs(Ok(42)))?,
        Ok(Some(vec![Score { points: 42 }, Score { points: 20 }]))
    );

    type Changed = CallbackRoot<Inputs, Result<Option<Vec<Score>>, i32>>;
    let other = Engine::builder()
        .module("app", |m| {
            m.value_type::<Score>()?;
            m.func_with_ctx("register", retain::<Changed>)
        })?
        .build()?;
    assert_import_mismatch(&producer, &other, &bytes, "register");
    Ok(())
}

#[derive(HostType)]
struct Player {
    hp: i32,
}

#[test]
fn scoped_host_capture_cannot_escape_but_a_scalar_snapshot_can() -> kagari::Result<()> {
    let program = Engine::builder()
        .module("app", |m| {
            m.host_type::<Player>()?;
            m.func_with_ctx("register", retain::<Read>)
        })?
        .build()?
        .compile(include_str!("fixtures/sdk/callbacks/scoped.kgr"))?;
    let escape = program.bind_scoped::<Player, (), ()>("escape")?;
    let snapshot = program.bind_scoped::<Player, (), ()>("snapshot")?;
    let mut actor = program.actor_with_data(None::<Read>);
    let mut player = Player { hp: 43 };
    let error = actor.scope_host(&escape, &mut player, ()).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert_eq!(
        error.to_string(),
        "scoped Host capability cannot be retained"
    );
    assert_eq!(player.hp, 42);
    assert!(actor.actor_data::<Option<Read>>().unwrap().is_none());
    actor.scope_host(&snapshot, &mut player, ())?;
    let hook = take::<Read>(&mut actor);
    player.hp = 0;
    actor.collect_idle()?;
    assert_eq!(actor.call_callback(&hook, ())?, 42);
    assert_eq!(player.hp, 0);
    Ok(())
}
