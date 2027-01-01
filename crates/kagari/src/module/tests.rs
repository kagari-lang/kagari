mod array_loans;
mod host_loans;

#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use crate::JitMode;
use crate::{
    Completion, Engine, Error, HostType, KagariValue, ModuleBuilder, NativeCtx, NativeFault,
    NativeModule, NativeRef, NativeType, Result, RuntimeErrorKind, SharedType,
    advanced::{
        CancellationToken, ConversionLimits, DefinitionId, DefinitionKind, HostCtx,
        HostDeclaration, HostFn, InstallError, LinkError, Managed, ManagedOutput, ModuleIdentity,
        NativeRoot, SharedHost,
    },
    error::EmbeddingError,
    module::HostContract,
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::compact::{NativeLinkFault, NativeStorageFault};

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
        *cx.actor_data_mut::<u32>()? += 1;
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
        "boost",
        |cancel: &CancellationToken, config: &mut Config, value: i32| {
            assert!(cancel.check().is_ok());
            config.multiplier += value;
        },
    )
}

fn multiplier(module: &mut ModuleBuilder) -> Result<()> {
    module.method("multiplier", |c: &Config| c.multiplier)
}

#[test]
fn inferred_names_reserve_local_methods_and_shared_getters() -> Result<()> {
    #[derive(SharedType)]
    struct Item {
        amount: i32,
    }

    let mut module = NativeModule::builder("game");
    module.shared_type::<Item>()?;
    assert!(matches!(module.method("get_amount", |s: &Item| s.amount),
        Err(Error::Configuration(message)) if message.contains("duplicate method Item::get_amount")));
    module.method("total", |s: &Item| s.amount)?;
    assert!(matches!(module.method("total", |s: &Item| s.amount),
        Err(Error::Configuration(message)) if message.contains("duplicate method Item::total")));
    let mut other = NativeModule::builder("game");
    other.method("level", |p: &Player| p.level)?;
    other.method("get_amount", |s: &Item| s.amount)?;
    assert!(matches!(
        other.shared_type::<Item>(),
        Err(Error::Configuration(message)) if message == "duplicate snapshot projection Item::amount"
    ));
    other.func("Item", || 0_i32)?;
    assert!(matches!(
        other.build(),
        Err(Error::Configuration(message)) if message == "unknown Native or Host receiver Item"
    ));
    Ok(())
}

fn exclusive_multiplier(module: &mut ModuleBuilder) -> Result<()> {
    module.method("multiplier", |c: &mut Config| c.multiplier)
}

fn bonus(module: &mut ModuleBuilder) -> Result<()> {
    module.native_type::<BonusValue>()?;
    module.method("multiplier", |bonus: &BonusValue| bonus.multiplier)?;
    module.func_with_ctx("bonus", |cx: &mut NativeCtx<'_, '_>| {
        cx.alloc_payload(BonusValue { multiplier: 1 })
    })
}

fn send_message(module: &mut ModuleBuilder) -> Result<()> {
    module.method("send_message", |p: &mut Player, text: &str| -> Score {
        let points = p.hp;
        p.hp -= text.len() as i32;
        Score {
            stats: Stats { points },
        }
    })
}

fn preview_message(module: &mut ModuleBuilder) -> Result<()> {
    module.method("send_message", |p: &Player, _: &str| Score {
        stats: Stats { points: p.hp },
    })
}

fn damage(module: &mut ModuleBuilder) -> Result<()> {
    module.method("damage", |p: &Player, before: Score| {
        before.stats.points - p.hp
    })
}

type Register = fn(&mut ModuleBuilder) -> Result<()>;

const COMBAT: [Register; 8] = [
    config,
    boost,
    multiplier,
    bonus,
    send_message,
    damage,
    ModuleBuilder::value_type::<Score>,
    ModuleBuilder::value_type::<Stats>,
];

fn combat(registrations: [Register; COMBAT.len()]) -> Result<NativeModule> {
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
    let install = || Engine::builder().add_modules([inventory(2)?, combat(COMBAT)?]);
    let engine = install()?.build()?;
    let source = include_str!("../../tests/fixtures/sdk_modules.kgr");
    let live = engine.compile(source)?;
    let hit = live.bind_scoped::<Player, (), i32>("hit")?;
    let mut actor = live.actor_with_data(0_u32);
    let mut player = Player { hp: 100, level: 3 };
    assert_eq!(actor.scope_host(&hit, &mut player, ())?, 79);
    assert_eq!((player.hp, player.level), (79, 3));
    assert_eq!(actor.actor_data::<u32>(), Some(&1));
    live.reload_source(include_str!("../../tests/fixtures/sdk/hit-update.kgr"))?;
    assert_eq!(actor.scope_host(&hit, &mut player, ())?, 76);
    assert_eq!(player.hp, 76);
    assert_eq!(actor.actor_data::<u32>(), Some(&2));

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
    let cancel = CancellationToken::default();
    let exported = engine.host_contract().unwrap().to_bytes(&cancel)?;
    assert_eq!(other.host_contract().unwrap().to_bytes(&cancel)?, exported);
    let imported = HostContract::from_bytes(&exported, &cancel)?;
    assert_eq!(imported.fingerprint(), contract);
    assert_eq!(imported.to_bytes(&cancel)?, exported);
    assert_eq!(
        imported
            .packages()
            .map(|package| package.as_str())
            .collect::<Vec<_>>(),
        ["game"]
    );
    let mut changed = COMBAT;
    changed[2] = exclusive_multiplier;
    let exclusive = Engine::builder()
        .add_modules([inventory(2)?, combat(changed)?])?
        .build()?;
    assert_ne!(
        exclusive.registered_modules_fingerprint().unwrap(),
        contract
    );
    let mut restricted = COMBAT;
    restricted[4] = preview_message;
    let readonly = Engine::builder()
        .add_modules([inventory(2)?, combat(restricted)?])?
        .build()?;
    assert_ne!(readonly.registered_modules_fingerprint().unwrap(), contract);
    // Compact carries the Native receiver loan on Config.multiplier.
    let exclusive_bytes = exclusive.export_bytes(source)?;
    let Err(Error::Link(error)) = engine.load_bytes(&exclusive_bytes) else {
        panic!("a shared receiver must not authorize an exclusive method");
    };
    assert!(
        matches!(&*error,
            LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch }
            if declaration.name() == Some("multiplier")),
        "{error:?}"
    );
    for (installation, result, hp, jit) in [
        (engine, 79, 79, false),
        (other, 71, 71, false),
        // The installation supplies Host passing styles. The shared preview
        // leaves hp unchanged after scoring, so hit detects zero damage.
        (readonly, -1, 82, false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (install()?.with_jit(JitMode::Eager).build()?, 79, 79, true),
    ] {
        let program = installation.load_bytes(&bytes)?;
        let run = program.bind_scoped::<Player, (), i32>("hit")?;
        let mut actor = program.actor_with_data(0_u32);
        let mut player = Player { hp: 100, level: 3 };
        assert_eq!(actor.scope_host(&run, &mut player, ())?, result);
        assert_eq!((player.hp, player.level), (hp, 3));
        assert_eq!(actor.actor_data::<u32>(), Some(&1));
        assert_eq!(actor.jit_entries(), u64::from(jit), "hit");
    }
    Ok(())
}

#[test]
fn host_method_conversion_limits_guard_mutation_and_release_the_receiver() -> Result<()> {
    let install = || {
        Engine::builder().module("game::combat", |m| {
            m.host_type::<Player>()?;
            m.value_type::<Score>()?;
            send_message(m)?;
            m.method("spend", |p: &mut Player, costs: Vec<i32>| {
                p.hp -= costs.into_iter().sum::<i32>();
                p.hp
            })
        })
    };
    let engine = install()?.build()?;
    let invalid = include_str!("../../tests/fixtures/sdk/player-readonly.kgr");
    let Err(Error::Preparation(error)) = engine.compile(invalid) else {
        panic!("a writable method does not authorize writes to readonly fields");
    };
    assert!(
        matches!(*error, EmbeddingError::Diagnostics { ref report }
            if report.records().iter().any(|d|
                d.code == "E0217" && d.slug == Some("invalid-assignment-target") && d.message.contains("`level` cannot be assigned")
            )
        ),
        "{error:?}"
    );

    let source = include_str!("../../tests/fixtures/sdk/host-methods.kgr");
    let bad_call = source.replace("p.spend([2, 4])", "p.spend(false)");
    let Err(failure) = engine.compile(&bad_call) else {
        panic!("expected an invalid Host method argument");
    };
    let report = failure.diagnostics().expect("Host argument error");
    let [record] = report.records() else {
        panic!("expected one rejected argument, got {report:?}");
    };
    assert_eq!(record.code, "E0204");
    assert_eq!(report.excerpt(record.span.unwrap()), Some("false"));
    assert_eq!(record.labels.len(), 1, "no generated declaration site");
    assert!(
        record
            .notes
            .iter()
            .any(|note| note.contains("game::combat::Player::spend") && note.contains("i32")),
        "{record:?}"
    );
    let bytes = engine.export_bytes(source)?;
    check_receiver_cleanup(&engine, &bytes, false)?;
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    check_receiver_cleanup(&install()?.with_jit(JitMode::Eager).build()?, &bytes, true)?;
    Ok(())
}

fn check_receiver_cleanup(engine: &Engine, bytes: &[u8], jit: bool) -> Result<()> {
    let entries_per_call = u64::from(jit);
    let program = engine.load_bytes(bytes)?;
    let spend = program.bind_scoped::<Player, (), i32>("spend")?;
    let send = program.bind_scoped::<Player, (), i32>("send")?;
    let mut actor = program.actor().with_conversion_limits(ConversionLimits {
        max_nodes: 1,
        ..ConversionLimits::default()
    });
    let mut player = Player { hp: 100, level: 3 };
    let input = actor.scope_host(&spend, &mut player, ()).unwrap_err();
    assert_eq!(
        input.kind(),
        RuntimeErrorKind::ResourceLimitExceeded,
        "{input}"
    );
    assert_eq!(player.hp, 100);
    assert_eq!(actor.jit_entries(), entries_per_call, "failed spend");
    let output = actor.scope_host(&send, &mut player, ()).unwrap_err();
    assert_eq!(
        output.kind(),
        RuntimeErrorKind::ResourceLimitExceeded,
        "{output}"
    );
    assert_eq!(player.hp, 97);
    assert_eq!(actor.jit_entries(), 2 * entries_per_call, "failed send");

    let mut actor = actor.with_conversion_limits(ConversionLimits::default());
    assert_eq!(actor.scope_host(&send, &mut player, ())?, 97);
    assert_eq!(
        actor.jit_entries(),
        3 * entries_per_call,
        "send after failure"
    );
    assert_eq!(actor.scope_host(&spend, &mut player, ())?, 88);
    assert_eq!(player.hp, 88);
    assert_eq!(
        actor.jit_entries(),
        4 * entries_per_call,
        "spend after failure"
    );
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
        let root = actor.root_native(BonusValue { multiplier: 9 })?;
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
fn provider_contracts_preserve_schema_and_ownership_but_ignore_rust_identity() -> Result<()> {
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

    #[derive(SharedType)]
    #[kagari(path = "game::Bonus")]
    struct BonusSnapshot {
        // Compare the ownership policy with no visible getters on either side.
        #[kagari(skip)]
        multiplier: i32,
    }

    assert_ne!(
        fingerprint(ModuleBuilder::native_type::<BonusValue>)?,
        fingerprint(ModuleBuilder::shared_type::<BonusSnapshot>)?
    );
    let mut wrong = NativeModule::builder("other");
    assert!(matches!(
        wrong.shared_type::<BonusSnapshot>(),
        Err(Error::Configuration(message)) if message.contains("Native target")
    ));
    // An exact Native marker with the right spelling cannot acquire a
    // mutable loan to a snapshot installed under that same declaration.
    #[derive(Clone, Copy, Debug, NativeType)]
    #[kagari(path = "game::Bonus")]
    struct Editable(i32);

    let mismatch = Engine::builder()
        .module("game", |module| {
            module.shared_type::<BonusSnapshot>()?;
            module.method("set", |bonus: &mut Editable| bonus.0 = 0)
        })?
        .build();
    assert!(matches!(mismatch,
        Err(Error::Configuration(message)) if message.contains("receiver in set")
    ));
    Ok(())
}

#[test]
fn async_installation_checks_the_executor_and_excludes_it_from_the_contract() -> Result<()> {
    let spawned = || {
        Engine::builder().module("service", |module| {
            module.async_func("query", |id: i32| async move { id })
        })
    };
    assert!(matches!(
        spawned()?.build(),
        Err(Error::Configuration(message))
            if message.contains("query") && message.contains("with_async_spawner")
    ));
    let engine = spawned()?.with_async_spawner(drop).build()?;
    let queued = Engine::builder()
        .module("service", |module| {
            module.pending_func(
                "query",
                |done: Completion<i32>, _: CancellationToken, id: i32| {
                    done.complete(id).unwrap();
                    Ok(())
                },
            )
        })?
        .build()?;
    let expected = engine.registered_modules_fingerprint().unwrap();
    assert_eq!(queued.registered_modules_fingerprint(), Some(expected));

    #[derive(KagariValue)]
    struct Local {
        config: NativeRoot<Config>,
    }

    // Installation rejects both directions before creating any worker.
    let local = || {
        Engine::builder()
            .with_async_spawner(drop)
            .module("game::combat", |module| {
                module.native_type::<Config>()?;
                module.value_type::<Local>()
            })
    };
    let send = local()?
        .module("service", |module| {
            module.async_func("send", |_item: Option<Local>| async {})
        })?
        .build();
    let receive = local()?
        .module("service", |module| {
            module.pending_func(
                "receive",
                |_: Completion<Vec<Local>>, _: CancellationToken| Ok(()),
            )
        })?
        .build();
    for (result, name) in [(send, "send"), (receive, "receive")] {
        assert!(matches!(result, Err(Error::Configuration(message))
            if message.contains(name) && message.contains("detached")));
    }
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
        Err(Error::Configuration(message)) if message.contains("missing record")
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
    // Both carriers are installed with the same short name. A method in
    // inventory must still borrow its own provider's exact payload.
    wrong.method("level", |p: &Player| p.level)?;
    wrong.value_type::<Score>()?;
    wrong.value_type::<Stats>()?;
    assert!(
        matches!(wrong.value_type::<Stats>(), Err(Error::Configuration(message)) if message.contains("duplicate declaration game::inventory::Stats"))
    );
    assert!(matches!(wrong.native_type::<Config>(),
        Err(Error::Configuration(message)) if message.contains("Native target")));
    assert!(matches!(
        Engine::builder()
            .module("game::combat", ModuleBuilder::host_type::<Player>)?
            .add_module(wrong.build()?)?
            .build(),
        Err(Error::Configuration(message)) if message.contains("incorrect Host receiver for Player::level")
    ));
    assert!(matches!(
        Engine::builder()
            .module("game", |module| module.func("combat", || 0_i32))?
            .add_module(combat(COMBAT)?)?
            .build(),
        Err(Error::Configuration(message)) if message.contains("module conflicts")
    ));
    Ok(())
}
