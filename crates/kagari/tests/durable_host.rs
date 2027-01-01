//! Durable SDK registrations and script proxies have separate lifetimes and authority.
#![cfg(feature = "source")]

use std::{
    mem,
    pin::pin,
    task::{Context, Poll, Waker},
};

#[cfg(all(feature = "jit-entry-counts", not(target_family = "wasm")))]
use kagari::JitMode;
use kagari::{
    DriveStatus, Engine, EngineBuilder, Error, ExecutionError, HostRoot, Program, RegisteredHost,
    Runtime, RuntimeErrorKind,
    advanced::{
        BindError, CancellationToken, Declared, DefinitionId, DefinitionKind, FutureRoot,
        HostDeclaration, ModuleIdentity,
    },
};
use kagari_derive::HostType;

const SOURCE: &str = include_str!("fixtures/sdk/durable-host.kgr");
const STALE: &str = "stale Host capability";

#[derive(HostType)]
struct Player {
    hp: i32,
}

// The static declaration deliberately differs from the SDK installation in combat.
impl HostDeclaration for Player {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::new("game", ["archive"]).unwrap())
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap()
    }
}

#[derive(HostType)]
#[kagari(name = "Player")]
struct Archived {
    hp: i32,
}

type Delayed = (HostRoot<Player>, FutureRoot<i32>);

#[track_caller]
fn failure<T>(result: Result<T, ExecutionError>) -> ExecutionError {
    let Err(error) = result else {
        panic!("unexpectedly accepted a Host capability");
    };
    error
}

#[track_caller]
fn host_failure<T>(result: Result<T, ExecutionError>, message: &str) {
    let error = failure(result);
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure, "{error}");
    assert_eq!(error.to_string(), message);
}

#[test]
fn sdk_identity_uses_the_installation_not_the_name_or_static_declaration() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("game::archive", |m| m.host_type::<Archived>())?
        .build()?;
    let bytes = engine.export_bytes(include_str!("fixtures/sdk/durable-host-archive.kgr"))?;
    let archive = engine.load_bytes(&bytes)?;
    let install_player = || -> kagari::Result<Program> {
        Engine::builder()
            .module("game::archive", |m| m.host_type::<Player>())?
            .build()?
            .load_bytes(&bytes)
    };
    let other = install_player()?;

    // The same artifact admits different Rust payloads in independent installations.
    let restore = other.bind::<(HostRoot<Player>,), HostRoot<Player>>("restore")?;
    let mut owner = other.actor();
    let player = owner.register_host(Player { hp: 9 })?;
    let root = owner.root_host(&player)?;
    owner.call(restore, (&root,))?;
    assert_eq!(owner.read_host(&player, |p| p.hp)?, 10);

    reject_registration(
        &mut install_player()?.actor(),
        &player,
        "Host capability belongs to a different installation",
    );
    let mut actor = archive.actor();
    reject_access(&mut actor, &player, "Host schema is not installed");
    host_failure(
        actor.register_host(Player { hp: 0 }),
        "Host schema is not installed",
    );
    assert!(matches!(
        archive.bind::<(HostRoot<Player>,), HostRoot<Archived>>("restore"),
        Err(Error::Bind(BindError::Signature))
    ));
    assert!(matches!(
        archive.bind::<(HostRoot<Archived>,), HostRoot<Player>>("restore"),
        Err(Error::Bind(BindError::Signature))
    ));

    // Declared names the script declaration, not the Rust payload in this store.
    type StaticRoot = HostRoot<Player, Declared>;
    let to_static = archive.bind::<(HostRoot<Archived>,), StaticRoot>("restore")?;
    let from_static = archive.bind::<(StaticRoot,), HostRoot<Archived>>("restore")?;
    let reg = actor.register_host(Archived { hp: 40 })?;
    let root = actor.root_host(&reg)?;
    let declared = actor.call(to_static, (&root,))?;
    actor.call(from_static, (&declared,))?;
    assert_eq!(actor.read_host(&reg, |p| p.hp)?, 42);
    host_failure(
        actor.remove_host(&player),
        "Host capability belongs to a different installation",
    );
    owner.remove_host(&player)?;
    actor.remove_host(&reg)?;
    Ok(())
}

#[test]
fn optional_hooks_preserve_signature_and_host_failures() -> kagari::Result<()> {
    let program = Engine::builder()
        .module("game::combat", |m| m.host_type::<Player>())?
        .build()?
        .compile(SOURCE)?;
    assert!(program.try_bind::<(), ()>("absent")?.is_none());
    assert!(program.try_bind_async::<(), ()>("absent")?.is_none());
    assert!(
        program
            .try_bind_scoped::<Player, (), ()>("absent")?
            .is_none()
    );
    assert!(program.try_function("absent")?.is_none());
    assert!(program.try_bind::<(), i32>("resumed")?.is_some());
    assert!(program.try_function("resumed")?.is_some());
    assert!(
        program
            .try_bind_async::<Delayed, HostRoot<Player>>("delayed")?
            .is_some()
    );
    assert!(
        program
            .try_bind_scoped::<Player, (), i32>("health")?
            .is_some()
    );
    assert!(matches!(
        program.try_bind::<(), bool>("resumed"),
        Err(Error::Bind(BindError::Signature))
    ));
    assert!(matches!(
        program.try_bind_async::<(), i32>("resumed"),
        Err(Error::Bind(BindError::Signature))
    ));
    assert!(matches!(
        program.try_bind_scoped::<Archived, (), i32>("health"),
        Err(Error::Bind(BindError::Host(_)))
    ));
    Ok(())
}

#[test]
fn durable_host_vm() -> kagari::Result<()> {
    exercise(Engine::builder(), false)
}

#[cfg(all(feature = "jit-entry-counts", not(target_family = "wasm")))]
#[test]
fn durable_host_jit() -> kagari::Result<()> {
    exercise(Engine::builder().with_jit(JitMode::Eager), true)
}

fn exercise(builder: EngineBuilder, jit: bool) -> kagari::Result<()> {
    let program = builder
        .module("game::combat", |m| m.host_type::<Player>())?
        .build()?
        .compile(SOURCE)?;
    sync_and_scoped(&program, jit)?;
    call_async(&program)?;
    revoke_while_parked(&program)?;
    cold_future_across_reload(&program)
}

fn reject_access(actor: &mut Runtime, reg: &RegisteredHost<Player>, message: &str) {
    host_failure(actor.root_host(reg), message);
    host_failure(actor.read_host(reg, |_| panic!("invalid read")), message);
    host_failure(actor.edit_host(reg, |_| panic!("invalid edit")), message);
}

fn reject_registration(actor: &mut Runtime, reg: &RegisteredHost<Player>, message: &str) {
    reject_access(actor, reg, message);
    host_failure(actor.remove_host(reg), message);
}

fn sync_and_scoped(program: &Program, jit: bool) -> kagari::Result<()> {
    let hit = program.bind::<(HostRoot<Player>, i32), HostRoot<Player>>("hit")?;
    let health = program.bind::<(HostRoot<Player>,), i32>("health")?;
    let mut actor = program.actor();
    let reg: RegisteredHost<Player> = actor.register_host(Player { hp: 50 })?;
    let root: HostRoot<Player> = actor.root_host(&reg)?;
    let before = actor.jit_entries();
    let alias = actor.call(hit, (&root, 8))?;
    assert_eq!(actor.jit_entries() - before, u64::from(jit));
    assert_eq!(actor.read_host(&reg, |p| p.hp)?, 42);
    let previous = actor.edit_host(&reg, |p| mem::replace(&mut p.hp, 17))?;
    assert_eq!(previous, 42);
    actor.collect_idle()?;
    assert_eq!(actor.call(health, (&alias,))?, 17);
    assert_eq!(actor.call(health, (&root,))?, 17);

    let mut peer = program.actor();
    let local = peer.register_host(Player { hp: 99 })?;
    reject_registration(
        &mut peer,
        &reg,
        "Host capability belongs to a different actor",
    );
    assert_eq!(
        failure(peer.call(hit, (&alias, 1))).kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_eq!(peer.read_host(&local, |p| p.hp)?, 99);
    peer.remove_host(&local)?;

    let escape = program.bind_scoped::<Player, (i32,), HostRoot<Player>>("hit")?;
    let read = program.bind_scoped::<Player, (), i32>("health")?;
    let mut lent = Player { hp: 30 };
    host_failure(
        actor.scope_host(&escape, &mut lent, (7,)),
        "scoped Host capability cannot be retained",
    );
    assert_eq!(lent.hp, 23);
    assert_eq!(actor.scope_host(&read, &mut lent, ())?, 23);
    assert_eq!(actor.read_host(&reg, |p| p.hp)?, 17);
    actor.remove_host(&reg)?;
    host_failure(actor.call(health, (&alias,)), STALE);
    Ok(())
}

fn call_async(program: &Program) -> kagari::Result<()> {
    let delayed = program.bind_async::<Delayed, HostRoot<Player>>("delayed")?;
    let health = program.bind::<(HostRoot<Player>,), i32>("health")?;
    let mut actor = program.actor();
    let reg = actor.register_host(Player { hp: 43 })?;
    let root = actor.root_host(&reg)?;
    let (gate, done) = actor.pending::<i32>()?;
    let alias = {
        let mut cx = Context::from_waker(Waker::noop());
        let mut call = pin!(actor.call_async(delayed, (&root, &gate)));
        assert!(call.as_mut().poll(&mut cx).is_pending());
        assert!(done.complete(7)?);
        let Poll::Ready(result) = call.as_mut().poll(&mut cx) else {
            panic!("the only dependency is ready");
        };
        result?
    };
    drop(root);
    assert_eq!(actor.call(health, (&alias,))?, 42);
    actor.remove_host(&reg)?;
    Ok(())
}

fn revoke_while_parked(program: &Program) -> kagari::Result<()> {
    let delayed = program.bind_async::<Delayed, HostRoot<Player>>("delayed")?;
    let resumed = program.bind::<(), i32>("resumed")?;
    let health = program.bind::<(HostRoot<Player>,), i32>("health")?;
    let mut actor = program.actor();
    let reg = actor.register_host(Player { hp: 10 })?;
    let root = actor.root_host(&reg)?;
    let (gate, done) = actor.pending::<i32>()?;
    let task = actor.submit(delayed, (&root, &gate))?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    assert!(task.outcome().is_none());
    assert_eq!(actor.read_host(&reg, |p| p.hp)?, 9);
    actor.remove_host(&reg)?;
    let next = actor.register_host(Player { hp: 80 })?;
    reject_registration(&mut actor, &reg, STALE);
    host_failure(actor.call(health, (&root,)), STALE);

    // The resumed body records the signal and returns the proxy without dereferencing it.
    assert!(done.complete(37)?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    let outcome = task.outcome().unwrap();
    assert_eq!(actor.call(resumed, ())?, 37);
    // A cached execution failure would give both readers the same error. Only
    // the owner can resolve the returned root and check its Host generation.
    assert_eq!(
        failure(program.actor().read_outcome(&outcome)).kind(),
        RuntimeErrorKind::StaleHandle
    );
    host_failure(actor.read_outcome(&outcome), STALE);
    let replacement = actor.root_host(&next)?;
    assert_eq!(actor.call(health, (&replacement,))?, 80);
    actor.remove_host(&next)?;
    Ok(())
}

fn cold_future_across_reload(program: &Program) -> kagari::Result<()> {
    let delayed = program.bind_async::<Delayed, HostRoot<Player>>("delayed")?;
    let health = program.bind::<(HostRoot<Player>,), i32>("health")?;
    let mut actor = program.actor();
    let reg = actor.register_host(Player { hp: 44 })?;
    let root = actor.root_host(&reg)?;
    let (gate, done) = actor.pending::<i32>()?;
    let cold = actor.create_future(delayed, (&root, &gate), &CancellationToken::default())?;
    drop(root);
    drop(gate);
    actor.collect_idle()?;
    let updated = SOURCE
        .replace("hit(player, 1)", "hit(player, 5)")
        .replace("- amount", "- amount * 2");
    program.reload_source(&updated)?;
    let scope = actor.task_scope();
    let task = scope.spawn(&mut actor, &cold)?;
    drop(cold);
    assert_eq!(actor.read_host(&reg, |p| p.hp)?, 44);
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    // The retained Future supplies 1, but its ordinary hit call now doubles it.
    assert_eq!(actor.read_host(&reg, |p| p.hp)?, 42);
    assert!(done.complete(8)?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    let outcome = task.outcome().unwrap();
    scope.close(&mut actor)?;
    assert_eq!(
        failure(program.actor().read_outcome(&outcome)).kind(),
        RuntimeErrorKind::StaleHandle
    );
    let alias = actor.read_outcome(&outcome)?;
    assert_eq!(actor.call(health, (&alias,))?, 42);

    let (gate, done) = actor.pending::<i32>()?;
    let current = actor.submit(delayed, (&alias, &gate))?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    assert!(done.complete(9)?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    let current = actor.read_outcome(&current.outcome().unwrap())?;
    assert_eq!(actor.call(health, (&current,))?, 32);
    actor.remove_host(&reg)?;
    let fresh = actor.register_host(Player { hp: 60 })?;
    let root = actor.root_host(&fresh)?;
    host_failure(actor.read_outcome(&outcome), STALE);
    assert_eq!(actor.call(health, (&root,))?, 60);
    actor.remove_host(&fresh)?;
    Ok(())
}
