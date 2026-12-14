use crate::{
    Engine, Error, Executable, HostType, KagariType, KagariValue, NativeCtx, NativeData,
    NativeFault, NativeModule, NativeRef, Result,
    advanced::{
        CancellationToken, DefinitionId, DefinitionKind, HostCtx, HostDeclaration, HostFn,
        ModuleIdentity, SharedHost,
    },
};
use kagari_bytecode::artifact::CompactArtifact;

#[derive(HostType)]
struct Player {
    hp: i32,
    #[kagari(readonly)]
    level: i32,
}

impl HostDeclaration for Player {
    fn declaration() -> DefinitionId {
        DefinitionId::root(ModuleIdentity::new("game", ["combat"]).unwrap())
            .unwrap()
            .child(DefinitionKind::HostType, "Player", 0)
            .unwrap()
    }
}

struct ReadLevel;

impl HostFn for ReadLevel {
    type Args = (SharedHost<Player, Player>,);
    type Output = i32;

    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        (player,): (NativeRef<'call, SharedHost<Player, Player>>,),
    ) -> std::result::Result<i32, NativeFault> {
        cx.read(&player, |player| player.level)
    }
}

#[derive(Clone, Copy, Debug, NativeData, KagariType)]
#[kagari(path = "game::combat::Config")]
struct Config {
    multiplier: i32,
}

#[derive(KagariValue)]
struct Stats {
    points: i32,
}

#[derive(KagariValue)]
struct Score {
    stats: Stats,
}

fn combat() -> Result<NativeModule> {
    let mut module = NativeModule::builder("game::combat");
    module.host_type::<Player>("Player")?;
    module.dto::<Score>()?;
    module.native_type::<Config>("Config")?;
    module.method("Config", "multiplier", |config: &Config| config.multiplier)?;
    module.method(
        "Config",
        "boost",
        |cancel: &CancellationToken, config: &mut Config, value: i32| {
            assert!(cancel.check().is_ok());
            config.multiplier += value;
        },
    )?;
    module.func_with_ctx("config", |cx: &mut NativeCtx<'_, '_>, seed: i32| {
        cx.alloc_payload(Config { multiplier: seed })
    })?;
    module.build()
}

fn length<'call>(
    cx: &mut NativeCtx<'call, '_>,
    text: NativeRef<'call, str>,
) -> std::result::Result<i32, NativeFault> {
    Ok(cx.string(&text)?.len() as i32)
}

fn inventory(multiplier: i32) -> Result<NativeModule> {
    let mut module = NativeModule::builder("game::inventory");
    module.host_func::<ReadLevel>("read_level")?;
    module.func("score", move |points: i32| {
        let points = points
            .checked_mul(multiplier)
            .ok_or(NativeFault::Failed("score overflow"))?;
        Ok(Score {
            stats: Stats { points },
        })
    })?;
    module.func("total", |label: &str, score: Score| {
        score.stats.points + label.len() as i32
    })?;
    module.func_with_ctx("length", length)?;
    module.build()
}

#[test]
fn cross_module_callbacks_use_the_installation_for_source_and_stripped_bytes() -> Result<()> {
    let engine = Engine::builder()
        .add_modules([inventory(2)?, combat()?])?
        .build()?;
    let source = include_str!("../../tests/fixtures/sdk_modules.kgr");
    let live = engine.compile(source)?.into_shared();
    let hit = live.bind_scoped::<Player, (), i32>("hit")?;
    let mut actor = live.actor();
    let mut player = Player { hp: 100, level: 3 };
    assert_eq!(actor.scope_host(&hit, &mut player, ())?, 82);
    live.reload_source(include_str!("../../tests/fixtures/sdk/hit-update.kgr"))?;
    assert_eq!(actor.scope_host(&hit, &mut player, ())?, 79);
    assert_eq!(player.hp, 79);

    let bytes = engine.export_bytes(source)?;
    let (_, attachment) =
        CompactArtifact::from_bytes(&bytes, &CancellationToken::default())?.into_parts();
    assert!(attachment.is_none());
    let other = Engine::builder()
        .add_modules([combat()?, inventory(3)?])?
        .build()?;
    for (installation, expected) in [(engine, 82), (other, 74)] {
        let program = installation.load_bytes(&bytes)?;
        let run = program.bind_scoped::<Player, (), i32>("hit")?;
        let mut actor = program.actor();
        let mut player = Player { hp: 100, level: 3 };
        assert_eq!(actor.scope_host(&run, &mut player, ())?, expected);
        assert_eq!(player.hp, expected);
    }
    Ok(())
}

#[test]
fn unresolved_types_and_wrong_storage_targets_reject_during_registration() -> Result<()> {
    assert!(matches!(
        Engine::builder()
            .add_module(inventory(2)?)?
            .module("game::combat", |module| module.host_type::<Player>("Player"))?
            .build(),
        Err(Error::Configuration(message)) if message.contains("missing DTO")
    ));
    let mut wrong = NativeModule::builder("game::inventory");
    assert!(matches!(wrong.native_type::<Config>("Config"),
        Err(Error::Configuration(message)) if message.contains("Native target")));
    assert!(matches!(
        Engine::builder()
            .module("game", |module| module.func("combat", || 0_i32))?
            .add_module(combat()?)?
            .build(),
        Err(Error::Configuration(message)) if message.contains("module conflicts")
    ));
    Ok(())
}
