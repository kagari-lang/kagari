#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use crate::JitMode;
use crate::{
    Engine, EngineBuilder, Result, RuntimeErrorKind,
    advanced::{CancellationToken, ConversionLimits},
};

use super::Player;

fn install() -> Result<EngineBuilder> {
    Engine::builder()
        .module("game::combat", |m| {
            m.host_type::<Player>()?;
            m.method(
                "Player",
                "total",
                |p: &Player,
                 a: i32,
                 b: i32,
                 c: i32,
                 d: i32,
                 e: i32,
                 f: i32,
                 g: i32,
                 h: i32,
                 i: i32,
                 j: i32,
                 k: i32,
                 l: i32,
                 n: i32,
                 o: i32,
                 q: i32,
                 r: i32| {
                    p.hp + a + b + c + d + e + f + g + h + i + j + k + l + n + o + q + r
                },
            )
        })?
        .module("game::actions", |m| {
            m.func(
                "combine",
                |name: &str, a: &Player, values: &[i32], b: &Player| {
                    assert!(std::ptr::eq(a, b));
                    assert_eq!(name, "hit");
                    a.hp + b.hp + values[1]
                },
            )?;
            m.func("change", |a: &mut Player, b: &Player| {
                a.hp += b.hp;
                a.hp
            })?;
            m.func("duplicate", |a: &mut Player, b: &mut Player| {
                a.hp += 1;
                b.hp += 2;
                a.hp
            })?;
            m.func(
                "transfer",
                |name: &str, data: &mut [i32], p: &mut Player, src: &[i32], owned: Vec<i32>| {
                    assert_eq!(name, "ok");
                    data[1] += src[0];
                    p.hp += owned[0];
                    vec![p.hp, 0, 1]
                },
            )
        })
}

#[test]
fn stripped_inferred_host_loans_validate_aliases_and_keep_completed_writes() -> Result<()> {
    let engine = install()?.build()?;
    let bytes = engine.export_bytes(include_str!("../../../tests/fixtures/sdk/host-loans.kgr"))?;
    for (engine, jit) in [
        (engine, false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (install()?.with_jit(JitMode::Eager).build()?, true),
    ] {
        let program = engine.load_bytes(&bytes)?;
        let mut actor = program.actor();
        let mut player = Player { hp: 10, level: 1 };
        let bind = |name: &str| program.bind_scoped::<Player, (), i32>(name);
        assert_eq!(actor.scope_host(&bind("shared")?, &mut player, ())?, 22);
        assert_eq!(actor.jit_entries(), u64::from(jit));
        for name in ["conflict", "writers"] {
            let error = actor.scope_host(&bind(name)?, &mut player, ()).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::HostBorrowConflict);
            assert_eq!(player.hp, 10);
        }
        let update = bind("update")?;
        if cfg!(feature = "cancellation") {
            let cancel = CancellationToken::default();
            cancel.cancel();
            let error = actor
                .scope_host_with_cancel(&update, &mut player, (), &cancel)
                .unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
        }
        for (nodes, expected) in [(2, 10), (3, 17)] {
            actor = actor.with_conversion_limits(ConversionLimits {
                max_nodes: nodes,
                ..Default::default()
            });
            let error = actor.scope_host(&update, &mut player, ()).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
            assert_eq!(player.hp, expected);
        }
        actor = actor.with_conversion_limits(ConversionLimits::default());
        assert_eq!(actor.scope_host(&update, &mut player, ())?, 31);
        assert_eq!(actor.scope_host(&bind("wide")?, &mut player, ())?, 160);
    }
    Ok(())
}
