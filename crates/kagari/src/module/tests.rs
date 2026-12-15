use crate::{
    Engine, Error, Executable, HostType, KagariValue, ModuleBuilder, NativeCtx, NativeFault,
    NativeModule, NativeRef, NativeType, Result,
    advanced::{
        CancellationToken, DefinitionId, DefinitionKind, HostCtx, HostDeclaration, HostFn,
        InstallError, Managed, ManagedOutput, ModuleIdentity, NativeRoot, SharedHost,
    },
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::NativeStorageFault;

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

#[derive(Clone, Copy, Debug, NativeType)]
#[kagari(path = "game::combat::Config")]
struct Config {
    multiplier: i32,
}

#[derive(Clone, Copy, Debug, NativeType)]
#[kagari(name = "Bonus")]
struct BonusValue {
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

fn config(module: &mut ModuleBuilder) -> Result<()> {
    module.native_type::<Config>()?;
    module.func_with_ctx("config", |cx: &mut NativeCtx<'_, '_>, seed: i32| {
        cx.alloc_payload(Config { multiplier: seed })
    })
}

fn boost(module: &mut ModuleBuilder) -> Result<()> {
    module.method(
        "Config",
        "boost",
        |cancel: &CancellationToken, config: &mut Config, value: i32| {
            assert!(cancel.check().is_ok());
            config.multiplier += value;
        },
    )
}

fn multiplier(module: &mut ModuleBuilder) -> Result<()> {
    module.method("Config", "multiplier", |c: &Config| c.multiplier)
}

fn exclusive_multiplier(module: &mut ModuleBuilder) -> Result<()> {
    module.method("Config", "multiplier", |c: &mut Config| c.multiplier)
}

fn bonus(module: &mut ModuleBuilder) -> Result<()> {
    module.native_type::<BonusValue>()?;
    module.method("Bonus", "multiplier", |bonus: &BonusValue| bonus.multiplier)?;
    module.func_with_ctx("bonus", |cx: &mut NativeCtx<'_, '_>| {
        cx.alloc_payload(BonusValue { multiplier: 1 })
    })
}

type Register = fn(&mut ModuleBuilder) -> Result<()>;

const COMBAT: [Register; 6] = [
    config,
    boost,
    multiplier,
    bonus,
    ModuleBuilder::value_type::<Score>,
    ModuleBuilder::value_type::<Stats>,
];

fn combat(registrations: [Register; 6]) -> Result<NativeModule> {
    let mut module = NativeModule::builder("game::combat");
    module.host_type::<Player>()?;
    for register in registrations {
        module.extend(register)?;
    }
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
        Ok::<_, NativeFault>(Score {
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
        .add_modules([inventory(2)?, combat(COMBAT)?])?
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
    let mut reversed = COMBAT;
    reversed.reverse();
    let other = Engine::builder()
        .add_modules([combat(reversed)?, inventory(3)?])?
        .build()?;
    let contract = engine.registered_modules_fingerprint().unwrap();
    assert_eq!(other.registered_modules_fingerprint(), Some(contract));
    let mut changed = COMBAT;
    changed[2] = exclusive_multiplier;
    let exclusive = Engine::builder()
        .add_modules([inventory(2)?, combat(changed)?])?
        .build()?;
    assert_ne!(
        exclusive.registered_modules_fingerprint().unwrap(),
        contract
    );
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

fn retain_bonus<'call>(
    cx: &mut NativeCtx<'call, '_>,
    value: NativeRef<'call, Managed<BonusValue>>,
) -> std::result::Result<ManagedOutput<BonusValue>, NativeFault> {
    cx.return_reference(&value)
}

#[test]
fn native_payloads_resolve_per_installation_before_call_binding() -> Result<()> {
    let install = |path| {
        Engine::builder()
            .module(path, |m| {
                m.func_with_ctx("retain", retain_bonus)?;
                m.native_type::<BonusValue>()
            })?
            .build()
    };
    let owners = ["game::combat", "other::rewards"];
    let engines = [install(owners[0])?, install(owners[1])?];
    assert_ne!(
        engines[0].registered_modules_fingerprint(),
        engines[1].registered_modules_fingerprint()
    );
    for (engine, path) in engines.iter().zip(owners) {
        // Vary only the owner in this signature to catch process-global resolution.
        let source = format!(
            "use {path}::{{Bonus, retain}}; pub fn echo(b: Bonus) -> Bonus {{ retain(b) }}"
        );
        let program = engine.load_bytes(&engine.export_bytes(&source)?)?;
        let echo = program.bind::<(NativeRoot<BonusValue>,), NativeRoot<BonusValue>>("echo")?;
        let mut actor = program.actor();
        let root =
            actor.root_native(BonusValue { multiplier: 9 }, &CancellationToken::default())?;
        let alias = actor.call(echo, (&root,))?;
        actor.edit_native(&alias, |v| v.multiplier += 1)?;
        assert_eq!(actor.read_native(&root, |v| v.multiplier)?, 10);
    }
    let ambiguous = Engine::builder()
        .module(owners[0], ModuleBuilder::native_type::<BonusValue>)?
        .module(owners[1], ModuleBuilder::native_type::<BonusValue>)?
        .build();
    assert!(matches!(ambiguous, Err(Error::Installation(error))
        if matches!(*error, InstallError::NativeStorage { source: NativeStorageFault::Mismatch, .. })));
    Ok(())
}

#[test]
fn value_only_contracts_preserve_schema_but_ignore_rust_carrier_identity() -> Result<()> {
    #[derive(KagariValue)]
    #[kagari(name = "Stats")]
    struct OtherStats {
        points: i32,
    }

    #[derive(KagariValue)]
    #[kagari(name = "Stats")]
    struct WideStats {
        points: i64,
    }

    let fingerprint = |register: Register| -> Result<_> {
        let engine = Engine::builder().module("game", register)?.build()?;
        Ok(engine.registered_modules_fingerprint().unwrap())
    };
    let original = fingerprint(ModuleBuilder::value_type::<Stats>)?;
    assert_eq!(
        original,
        fingerprint(ModuleBuilder::value_type::<OtherStats>)?
    );
    assert_ne!(
        original,
        fingerprint(ModuleBuilder::value_type::<WideStats>)?
    );
    Ok(())
}

#[test]
fn unresolved_types_and_wrong_storage_targets_reject_during_registration() -> Result<()> {
    #[derive(HostType)]
    #[kagari(path = "game::combat::Player")]
    struct CombatPlayer {}

    #[derive(HostType)]
    #[kagari(name = "Player")]
    struct InventoryPlayer {}

    assert!(matches!(
        Engine::builder()
            .add_module(inventory(2)?)?
            .module("game::combat", |module| module.host_type::<Player>())?
            .build(),
        Err(Error::Configuration(message)) if message.contains("missing DTO")
    ));
    NativeModule::builder("game::combat").host_type::<CombatPlayer>()?;
    let mut wrong = NativeModule::builder("game::inventory");
    assert!(matches!(
        wrong.host_type::<CombatPlayer>(),
        Err(Error::Configuration(message)) if message.contains("Host target game::combat::Player")
    ));
    wrong.host_type::<InventoryPlayer>()?;
    assert!(matches!(
        wrong.host_type::<Player>(),
        Err(Error::Configuration(message)) if message.contains("duplicate declaration game::inventory::Player")
    ));
    wrong.value_type::<Score>()?;
    wrong.value_type::<Stats>()?;
    assert!(
        matches!(wrong.value_type::<Stats>(), Err(Error::Configuration(message)) if message.contains("duplicate declaration game::inventory::Stats"))
    );
    assert!(matches!(wrong.native_type::<Config>(),
        Err(Error::Configuration(message)) if message.contains("Native target")));
    assert!(matches!(
        Engine::builder()
            .module("game", |module| module.func("combat", || 0_i32))?
            .add_module(combat(COMBAT)?)?
            .build(),
        Err(Error::Configuration(message)) if message.contains("module conflicts")
    ));
    Ok(())
}
