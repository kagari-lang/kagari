//! Injected callback parameters must not occupy script argument or loan slots.
#![cfg(feature = "source")]

use std::cell::Cell;

use kagari::{
    ActorData, ArrayRoot, Engine, NativeFault, NativeRef, Program, RuntimeErrorKind, TypedFunc,
    advanced::{
        CancellationToken, ConversionLimits, DefinitionId, DefinitionKind, HostCtx,
        HostDeclaration, HostFn, ModuleIdentity, SharedHost,
    },
};
use kagari_derive::HostType;

fn counters() -> kagari::Result<Program> {
    Engine::builder()
        .module("game", |m| {
            m.func("ping", |cancel: &CancellationToken| {
                cancel.check()?;
                Ok::<_, NativeFault>(42)
            })?;
            m.func("score", |ActorData(score): ActorData<&Cell<i32>>| {
                score.get()
            })?;
            m.func(
                "increment",
                |ActorData(score): ActorData<&mut Cell<i32>>| {
                    *score.get_mut() += 1;
                    score.get()
                },
            )?;
            m.func(
                "combine",
                |cancel: &CancellationToken,
                 ActorData(score): ActorData<&Cell<i32>>,
                 a: i32,
                 b: &str,
                 c: i32,
                 d: i32,
                 e: &[i32],
                 f: i32,
                 g: i32,
                 h: i32,
                 i: i32,
                 j: i32,
                 k: Vec<i32>,
                 l: i32,
                 m: i32,
                 n: i32,
                 o: String,
                 p: i32| {
                    cancel.check()?;
                    assert_eq!(
                        [a, c, d, f, g, h, i, j, l, m, n, p],
                        [1, 3, 4, 6, 7, 8, 9, 10, 12, 13, 14, 16]
                    );
                    assert_eq!((b, o.as_str()), ("two", "fifteen"));
                    assert_eq!(e, &[5]);
                    assert_eq!(k, [11]);
                    Ok::<_, NativeFault>(score.get() + e[0] + k[0] + p)
                },
            )
        })?
        .build()?
        .compile(include_str!("fixtures/sdk/actor-injection.kgr"))
}

#[test]
fn zero_and_sixteen_script_arguments_keep_send_only_data_actor_local() -> kagari::Result<()> {
    let program = counters()?;
    let read = program.bind::<(), i32>("read")?;
    let bump = program.bind::<(), i32>("bump")?;
    let wide = program.bind::<(), i32>("wide")?;
    let mut a = program.actor_with_data(Cell::new(9));
    let mut b = program.actor_with_data(Cell::new(100));
    assert_eq!(a.call(bump, ())?, 10);
    assert_eq!(a.call(wide, ())?, 42);
    assert_eq!(b.call(read, ())?, 100);
    b.actor_data_mut::<Cell<i32>>().unwrap().set(20);
    assert_eq!(b.call(wide, ())?, 52);
    assert_eq!(a.call(read, ())?, 10);
    Ok(())
}

#[test]
fn missing_and_wrong_data_fail_only_callbacks_that_request_it() -> kagari::Result<()> {
    let program = counters()?;
    let probe = program.bind::<(), i32>("probe")?;
    let read = program.bind::<(), i32>("read")?;
    let bump = program.bind::<(), i32>("bump")?;
    for (mut actor, message) in [
        (program.actor(), "actor has no data"),
        (program.actor_with_data(9_i32), "actor data type mismatch"),
    ] {
        for function in [read, bump] {
            let error = actor.call(function, ()).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
            assert_eq!(error.to_string(), NativeFault::Failed(message).to_string());
            assert_eq!(actor.call(probe, ())?, 42);
        }
    }
    Ok(())
}

#[derive(HostType)]
struct Player {
    hp: i32,
}

fn transfers() -> kagari::Result<Program> {
    Engine::builder()
        .module("game", |m| {
            m.host_type::<Player>()?;
            m.func(
                "transfer",
                |cancel: &CancellationToken,
                 ActorData(calls): ActorData<&mut i32>,
                 label: &str,
                 dst: &mut [i32],
                 player: &mut Player,
                 src: &[i32],
                 stop: bool,
                 before: Vec<i32>| {
                    assert_eq!(label, "hit");
                    assert_eq!(before, dst);
                    *calls += 1;
                    dst[0] += src[0];
                    player.hp -= src[0];
                    if stop {
                        cancel.cancel();
                    }
                    cancel.check()?;
                    Ok::<_, NativeFault>(vec![before[0], player.hp, *calls])
                },
            )
        })?
        .build()?
        .compile(include_str!("fixtures/sdk/actor-injection-loans.kgr"))
}

type Transfer = (ArrayRoot<i32>, ArrayRoot<i32>, bool);

#[test]
fn owned_inputs_then_alias_checks_precede_data_lookup_and_mutation() -> kagari::Result<()> {
    let program = transfers()?;
    let samples = program.bind::<(i32,), ArrayRoot<i32>>("samples")?;
    let apply = program.bind_scoped::<Player, Transfer, i32>("apply")?;
    let mut player = Player { hp: 40 };
    let mut actor = program.actor();
    let dst = actor.call(samples, (2,))?;
    let src = actor.call(samples, (3,))?;
    let alias = (&dst, &dst, false);
    actor = actor.with_conversion_limits(ConversionLimits {
        max_nodes: 1,
        ..ConversionLimits::default()
    });
    let error = actor.scope_host(&apply, &mut player, alias).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    actor = actor.with_conversion_limits(ConversionLimits::default());
    let error = actor.scope_host(&apply, &mut player, alias).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostBorrowConflict);
    let error = actor
        .scope_host(&apply, &mut player, (&dst, &src, false))
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
    assert_eq!(
        error.to_string(),
        NativeFault::Failed("actor has no data").to_string()
    );
    assert_eq!(actor.borrow(&dst)?, &[2]);
    assert_eq!(player.hp, 40);
    Ok(())
}

#[test]
fn failed_output_and_explicit_cancellation_commit_once_and_release_loans() -> kagari::Result<()> {
    let program = transfers()?;
    let samples = program.bind::<(i32,), ArrayRoot<i32>>("samples")?;
    let apply = program.bind_scoped::<Player, Transfer, i32>("apply")?;
    let mut player = Player { hp: 40 };
    let mut actor = program.actor_with_data(0_i32);
    let dst = actor.call(samples, (2,))?;
    let src = actor.call(samples, (3,))?;
    let args = (&dst, &src, false);
    let error = actor
        .scope_host(&apply, &mut player, (&dst, &dst, false))
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::HostBorrowConflict);
    assert_eq!(actor.actor_data::<i32>(), Some(&0));
    assert_eq!(actor.borrow(&dst)?, &[2]);
    assert_eq!(player.hp, 40);

    // The snapshot costs two nodes; the receipt needs four.
    actor = actor.with_conversion_limits(ConversionLimits {
        max_nodes: 2,
        ..ConversionLimits::default()
    });
    let error = actor.scope_host(&apply, &mut player, args).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(actor.actor_data::<i32>(), Some(&1));
    assert_eq!(actor.borrow(&dst)?, &[5]);
    assert_eq!(player.hp, 37);

    actor = actor.with_conversion_limits(ConversionLimits::default());
    let cancel = CancellationToken::default();
    let error = actor
        .scope_host_with_cancel(&apply, &mut player, (&dst, &src, true), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    assert!(cancel.check().is_err());
    assert_eq!(actor.actor_data::<i32>(), Some(&2));
    assert_eq!(actor.borrow(&dst)?, &[8]);
    assert_eq!(player.hp, 34);

    actor.collect_idle()?;
    assert_eq!(actor.scope_host(&apply, &mut player, args)?, 8 + 31 + 3);
    assert_eq!(actor.actor_data::<i32>(), Some(&3));
    assert_eq!(actor.borrow(&dst)?, &[11]);
    assert_eq!(actor.borrow(&src)?, &[3]);
    assert_eq!(player.hp, 31);
    Ok(())
}

impl HostDeclaration for Player {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::new("game", ["combat"]).unwrap())
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap()
    }
}

struct Round {
    step: TypedFunc<(i32,), i32>,
    total: i32,
}

struct Drive;

impl HostFn for Drive {
    type Args = (SharedHost<Player, Player>,);
    type Output = i32;

    const REENTRANT: bool = true;

    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        (player,): (NativeRef<'call, SharedHost<Player, Player>>,),
    ) -> Result<i32, NativeFault> {
        let step = cx.actor_data::<Round>()?.step;
        let Err(NativeFault::Execution(error)) = cx.reenter(step, (-1,)) else {
            panic!("expected the nested adjustment to fail");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
        assert_eq!(
            error.to_string(),
            NativeFault::Failed("after adjustment").to_string()
        );
        assert_eq!(cx.actor_data::<Round>()?.total, 9);
        cx.actor_data_mut::<Round>()?.total += 1;
        let amount = cx.read(&player, |p| p.hp)?;
        cx.reenter(step, (amount,))
    }
}

#[test]
fn reentry_restores_outer_access_after_a_failed_injected_callback() -> kagari::Result<()> {
    let program = Engine::builder()
        .module("game::combat", |m| {
            m.host_type::<Player>()?;
            m.host_func::<Drive>("drive")?;
            m.func(
                "adjust",
                |ActorData(round): ActorData<&mut Round>, delta: i32| {
                    round.total += delta;
                    if delta < 0 {
                        return Err(NativeFault::Failed("after adjustment"));
                    }
                    Ok(round.total)
                },
            )?;
            m.func(
                "finish",
                |ActorData(round): ActorData<&Round>, player: &mut Player, result: i32| {
                    assert_eq!(round.total, result);
                    player.hp = result;
                    player.hp
                },
            )
        })?
        .build()?
        .compile(include_str!("fixtures/sdk/actor-injection-reentry.kgr"))?;
    let run = program.bind_scoped::<Player, (), i32>("run")?;
    let step = program.bind::<(i32,), i32>("step")?;
    let mut actor = program.actor_with_data(Round { step, total: 10 });
    let mut player = Player { hp: 32 };
    assert_eq!(actor.scope_host(&run, &mut player, ())?, 42);
    assert_eq!(player.hp, 42);
    assert_eq!(actor.actor_data::<Round>().unwrap().total, 42);
    assert_eq!(actor.call(step, (1,))?, 43);
    Ok(())
}
