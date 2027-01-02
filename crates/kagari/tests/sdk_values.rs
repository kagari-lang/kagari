//! The SDK's typed conversions use the same actor as dynamic roots and callbacks.
#![cfg(feature = "source")]

#[cfg(all(feature = "derive", feature = "std-collections"))]
#[path = "sdk_values/automation.rs"]
mod automation;
#[cfg(feature = "derive")]
#[path = "sdk_values/custom_views.rs"]
mod custom_views;
#[cfg(feature = "derive")]
#[path = "sdk_values/game.rs"]
mod game;
#[cfg(feature = "derive")]
#[path = "support/patch.rs"]
mod patch;
#[cfg(feature = "derive")]
#[path = "sdk_values/products.rs"]
mod products;
#[cfg(feature = "derive")]
#[path = "sdk_values/purchase.rs"]
mod purchase;
#[cfg(all(feature = "derive", feature = "std-collections"))]
#[path = "support/scratch.rs"]
mod scratch;
#[cfg(feature = "derive")]
#[path = "sdk_values/shared.rs"]
mod shared;
#[cfg(feature = "derive")]
#[path = "sdk_values/ui.rs"]
mod ui;

use std::{cell::Cell, sync::Arc};
#[cfg(feature = "derive")]
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    thread,
};

use kagari::advanced::BindError;
#[cfg(all(feature = "derive", feature = "std-collections"))]
use kagari::advanced::InstallError;
#[cfg(feature = "derive")]
use kagari::advanced::{FutureRoot, LinkError, NativeRoot};
#[cfg(feature = "derive")]
use kagari::engine::source::export;
use kagari::{
    Error, RuntimeErrorKind,
    advanced::{CancellationToken, ConversionLimits, ConversionStage, ReflectionAccessError},
    prelude::*,
};
#[cfg(all(feature = "derive", feature = "std-collections"))]
use kagari_base::{cancellation::Cancelled, identity::ModuleIdentity};
#[cfg(all(feature = "derive", feature = "std-collections"))]
use kagari_bytecode::{artifact::CompactArtifact, word::Operands};
use kagari_runtime::compact::StructFieldBindError;
#[cfg(feature = "derive")]
use kagari_source::source::SourceFile;
use kagari_types::ty::TyKind;

#[cfg(feature = "derive")]
#[derive(Clone, Copy, Debug, NativeType)]
struct Config {
    multiplier: i32,
}

#[cfg(feature = "derive")]
#[derive(KagariValue)]
struct Score {
    points: i32,
    config: NativeRoot<Config>,
}

#[cfg(feature = "derive")]
#[test]
fn registered_score_supports_copies_and_identity_through_one_named_slot() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("game", |m| m.value_type::<Score>())?
        .module("game::settings", |m| m.native_type::<Config>())?
        .build()?;
    let bytes = engine.export_bytes(include_str!("fixtures/sdk/values/provider.kgr"))?;
    let program = engine.load_bytes(&bytes)?;
    let copy = program.bind::<(Score,), Score>("echo")?;
    let keep = program.bind::<(Score,), Root<Score>>("echo")?;
    let reuse = program.bind::<(Root<Score>,), Root<Score>>("echo")?;
    let increment = program.bind::<(Root<Score>,), Score>("increment")?;
    let mut actor = program.actor();
    // Score is legal for an actor-local call. Its nested Native root
    // prevents detachment even inside otherwise owned containers.
    assert!(matches!(
        actor.pending::<Result<Vec<Score>, String>>(),
        Err(error) if error.kind() == RuntimeErrorKind::ModuleValidation
    ));
    let config = actor.root_native(Config { multiplier: 2 })?;
    let owned = actor.call(copy, (Score { points: 7, config },))?;
    assert_eq!(owned.points, 7);
    let root = actor.call(keep, (owned,))?;
    let same = actor.call(reuse, (&root,))?;
    let updated = actor.call(increment, (&root,))?;
    assert_eq!(updated.points, 8);
    actor.edit_native(&updated.config, |config| config.multiplier += 1)?;
    let observed = actor.snapshot(&same)?;
    assert_eq!(observed.points, 8);
    assert_eq!(
        actor.read_native(&observed.config, |config| config.multiplier)?,
        3
    );
    let mut other = program.actor();
    assert_eq!(
        other.call(reuse, (&root,)).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    Ok(())
}

#[cfg(feature = "derive")]
#[derive(Debug, PartialEq, KagariValue)]
struct Wallet {
    player: String,
    coins: i32,
}

#[cfg(feature = "derive")]
fn load_record_package(engine: &Engine, source: &str) -> kagari::Result<Program> {
    let checked = engine
        .source_session(Some("/"))?
        .compile_source(SourceFile::new("memory:///main.kgr", source))?;
    let files = export(&checked, Default::default())?.to_packages(&CancellationToken::default())?;
    assert_eq!(files[0].bytes, engine.export_bytes(source)?);
    let dependencies: Vec<_> = files[1..]
        .iter()
        .map(|file| file.bytes.as_slice())
        .collect();
    engine.load(ArtifactInput::bytes(&files[0].bytes).with_dependencies(&dependencies))
}

#[cfg(feature = "derive")]
#[test]
fn async_outcome_decodes_registered_values_only_on_the_owning_actor() -> kagari::Result<()> {
    type Inputs = (Wallet, FutureRoot<i32>);
    let engine = Engine::builder()
        .module("game", ModuleBuilder::value_type::<Wallet>)?
        .build()?;
    let source = include_str!("fixtures/sdk/values/async-outcome.kgr");
    let compiled = engine.compile(source)?;
    assert!(matches!(
        compiled.bind_async::<Inputs, Result<Wallet, i32>>("buy"),
        Err(Error::Bind(BindError::Signature))
    ));
    for program in [compiled, load_record_package(&engine, source)?] {
        let buy = program.bind_async::<Inputs, Result<Wallet, String>>("buy")?;
        let submit = |actor: &mut Runtime, player: &str| -> kagari::Result<_> {
            let wallet = Wallet {
                player: player.into(),
                coins: 10,
            };
            let (price, reply) = actor.pending::<i32>()?;
            let task = actor.submit(buy, (wallet, &price))?;
            Ok((task, reply))
        };
        let mut actor = program.actor();
        let (first, offer) = submit(&mut actor, "Mira")?;
        let (second, expensive) = submit(&mut actor, "Eli")?;
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        assert!(first.outcome().is_none() && second.outcome().is_none());
        assert!(offer.complete(3)?);
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        let outcome = first.outcome().expect("first purchase completed");
        drop(first);
        assert!(second.outcome().is_none());
        assert!(expensive.complete(12)?);
        assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
        assert_eq!(
            actor.read_outcome(&second.outcome().unwrap())?,
            Err("insufficient funds".into())
        );
        assert_eq!(
            program.actor().read_outcome(&outcome).unwrap_err().kind(),
            RuntimeErrorKind::StaleHandle
        );
        assert_eq!(
            actor.read_outcome_with_cancel(&outcome, &CancellationToken::default())?,
            Ok(Wallet {
                player: "Mira".into(),
                coins: 7
            })
        );
    }
    Ok(())
}

#[cfg(feature = "derive")]
#[test]
fn owned_replies_convert_at_the_await_or_the_joined_endpoint() -> kagari::Result<()> {
    type Reply = Result<Wallet, String>;
    type Input = FutureRoot<Root<Reply>>;
    let engine = Engine::builder()
        .module("game", ModuleBuilder::value_type::<Wallet>)?
        .build()?;
    let source = include_str!("fixtures/sdk/values/async-outcome.kgr");
    let program = load_record_package(&engine, source)?;
    let receive = program.bind_async::<(Input,), i32>("receive")?;
    let credited = program.bind_async::<(Input, FutureRoot<i32>), i32>("credited")?;
    let mut actor = program.actor().with_conversion_limits(ConversionLimits {
        max_string_bytes: 4,
        ..ConversionLimits::default()
    });
    let (reply, send) = actor.pending::<Reply>()?;
    let waiting = actor.submit(receive, (&reply,))?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    thread::spawn(move || {
        assert!(
            send.complete(Ok(Wallet {
                player: "Mira".into(),
                coins: 8
            }))
            .unwrap()
        );
        assert!(!send.complete(Err("late".into())).unwrap());
    })
    .join()
    .unwrap();
    assert!(waiting.outcome().is_none());
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    assert_eq!(waiting.outcome().unwrap().result().unwrap(), 8);

    let (reply, send) = actor.pending::<Reply>()?;
    let (bonus, add) = actor.pending::<i32>()?;
    let joined = actor.submit(credited, (&reply, &bonus))?;
    assert!(send.complete(Err("busy".into()))?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    assert!(add.complete(5)?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    assert_eq!(joined.outcome().unwrap().result().unwrap(), 4);

    // The worker accepts the message. Only the actor can enforce its
    // conversion limit. The scalar script result never needs a string codec.
    let (reply, send) = actor.pending::<Reply>()?;
    let waiting = actor.submit(receive, (&reply,))?;
    assert!(send.complete(Ok(Wallet {
        player: "oversized".into(),
        coins: 9
    }))?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    let failed = waiting.outcome().unwrap();
    let error = failed.result().unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.conversion_stage(), Some(ConversionStage::Output));
    let span = error.location().unwrap().source().unwrap().span();
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "reply.await"
    );
    Ok(())
}

#[cfg(feature = "derive")]
#[test]
fn packed_collections_round_trip_and_reject_duplicate_outputs() -> kagari::Result<()> {
    #[derive(Clone, Debug, PartialEq, KagariValue)]
    struct Item {
        count: i32,
    }

    #[derive(Clone, Debug, PartialEq, KagariValue)]
    enum Reward {
        Empty,
        Granted(Item),
    }

    // Script moves these values through the array without constructing
    // the registered enum. Its declaration must suffice for both codecs.
    #[derive(Clone, Debug, PartialEq, KagariValue)]
    enum Glyph {
        Empty,
        Rune(char),
    }

    #[derive(Clone, Debug, PartialEq, KagariValue)]
    struct Inventory {
        items: Vec<Item>,
        featured: Option<Item>,
        reward: Reward,
        glyphs: Vec<Glyph>,
        flags: Vec<Option<bool>>,
        history: Vec<Option<Option<bool>>>,
        marks: Vec<Option<Glyph>>,
        bytes: Vec<u8>,
        slots: Box<[i32]>,
        waiting: VecDeque<i32>,
        prices: BTreeMap<i32, i32>,
        labels: HashMap<i32, String>,
        zones: BTreeSet<i32>,
        badges: HashSet<i32>,
    }

    let engine = Engine::builder()
        .module("game", |module| {
            module.value_type::<Inventory>()?;
            module.func("restock", |mut items: Vec<Item>| {
                items.push(Item {
                    count: items[0].count + items[1].count,
                });
                items
            })
        })?
        .build()?;
    let source = include_str!("fixtures/sdk/values/packed-collections.kgr");
    let input = Inventory {
        items: vec![Item { count: 2 }, Item { count: 7 }],
        featured: Some(Item { count: 4 }),
        reward: Reward::Granted(Item { count: 11 }),
        glyphs: vec![
            Glyph::Empty,
            Glyph::Rune('\0'),
            Glyph::Rune(char::MAX),
            Glyph::Empty,
        ],
        flags: vec![None, Some(false), None],
        history: vec![Some(Some(false)), Some(None), None, None],
        marks: vec![Some(Glyph::Rune('\u{e000}')), Some(Glyph::Empty), None],
        bytes: vec![0, 0xff, 0x80, 0],
        slots: Box::new([20, 5]),
        waiting: VecDeque::from([9, 1]),
        prices: BTreeMap::from([(8, 3), (2, 17)]),
        labels: HashMap::from([(4, "ring".into()), (9, "gem".into())]),
        zones: BTreeSet::from([6, 3]),
        badges: HashSet::from([42, 11, 27]),
    };
    let mut expected = input.clone();
    expected.glyphs[3] = Glyph::Rune(char::MAX);
    expected.flags[2] = Some(true);
    expected.history[3] = Some(Some(true));
    expected.marks[2] = Some(Glyph::Rune('\u{e000}'));
    expected.bytes[0] = 0xff;
    expected.items.push(Item { count: 9 });
    expected.items[0].count += 17 + 5 + 9 + 3;
    let compiled = engine.compile(source)?;
    let update = compiled.bind::<(Inventory, i32), Inventory>("update")?;
    assert_eq!(compiled.actor().call(update, (input.clone(), 0))?, expected);

    let bytes = engine.export_bytes(source)?;
    let program = engine.load_bytes(&bytes)?;
    let update = program.bind::<(Inventory, i32), Inventory>("update")?;
    let calls = program.bind::<(), i32>("calls")?;
    let mut actor = program.actor().with_conversion_limits(ConversionLimits {
        max_nodes: 128,
        ..ConversionLimits::default()
    });

    let mut oversized = input.clone();
    oversized.bytes.resize(128, 0xff);
    let error = actor.call(update, (oversized, 0)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(
        error.conversion_stage(),
        Some(ConversionStage::Input { index: 0 })
    );
    assert_eq!(actor.call(calls, ())?, 0);

    for (mode, reason) in [
        (
            1,
            "record field prices: record element 1: duplicate map key",
        ),
        (
            2,
            "record field badges: record element 2: duplicate set element",
        ),
    ] {
        let error = actor.call(update, (input.clone(), mode)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
        assert_eq!(error.conversion_stage(), Some(ConversionStage::Output));
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(actor.call(calls, ())?, mode);
    }
    assert_eq!(actor.call(update, (input, 0))?, expected);
    assert_eq!(actor.call(calls, ())?, 3);
    Ok(())
}

#[cfg(all(feature = "derive", feature = "std-collections"))]
fn adapter_frame(bytes: &[u8]) -> (RuntimeLimits, usize) {
    let cancel = CancellationToken::default();
    let (product, _) = CompactArtifact::from_bytes(bytes, &cancel)
        .unwrap()
        .into_parts();
    let (image, ()) = product
        .prepare_for_link(true, false, &Default::default(), &cancel, |_| {
            Ok::<(), Cancelled>(())
        })
        .unwrap();
    let name = |idx: usize| image.program.functions[idx].identity.declaration.name();
    let (id, frame) = image
        .frames
        .iter()
        .find(|(id, _)| name(id.index()) == Some("from_entries"))
        .expect("the map importer holds a pair");
    let call = image.decoded[id.index()]
        .iter()
        .find(|op| {
            matches!(
                op.operands,
                Operands::CallDirect { target, .. } if name(target as usize) == Some("new")
            )
        })
        .expect("the importer calls HashMap::new");
    (scratch::limits(1, frame.extent), call.start_pc)
}

#[cfg(all(feature = "derive", feature = "std-collections"))]
#[test]
fn map_adapter_keeps_implicit_batch_operations_in_stripped_bytecode() -> kagari::Result<()> {
    #[derive(Debug, KagariValue)]
    #[kagari(path = "game::Ranking")]
    struct Ranking {
        #[kagari(as = "std::collections::HashMap")]
        scores: BTreeMap<i32, i64>,
    }

    #[derive(HostType)]
    struct Referee {
        bonus: i64,
    }

    let missing = Engine::builder()
        .module("game", ModuleBuilder::value_type::<Ranking>)?
        .build();
    let Err(Error::Installation(error)) = missing else {
        panic!("an uninstalled collection adapter must fail during registration");
    };
    assert!(matches!(*error, InstallError::RecordCollection { .. }));
    let message = error.to_string();
    assert!(message.contains("Ranking.scores"), "{message}");
    assert!(message.contains("std::collections::HashMap"), "{message}");

    let engine = Engine::builder()
        .with_std_modules([StdModule::Collections])
        .module("game", |module| {
            module.value_type::<Ranking>()?;
            module.host_type::<Referee>()?;
            module.method(
                "apply_bonus",
                |cancel: &CancellationToken,
                 referee: &mut Referee,
                 label: &str,
                 key: i32,
                 mut board: Ranking| {
                    assert!(cancel.check().is_ok());
                    assert_eq!(label, "final");
                    *board.scores.get_mut(&key).unwrap() += referee.bonus;
                    referee.bonus = 0;
                    board
                },
            )?;
            module.func("award", |name: &str, mut board: Ranking| {
                assert_eq!(name, "winner");
                board.scores.insert(9, 14);
                board
            })
        })?
        .build()?;
    let source = include_str!("fixtures/sdk/values/map-adapter.kgr");
    let bytes = engine.export_bytes(source)?;
    let compiled = engine.compile(source)?;
    let promote = compiled.bind::<(Ranking,), Ranking>("promote")?;
    // Admit from_entries including its (K, V) component homes. The
    // first nested call must fail at HashMap::new, after admission.
    let (limits, new_pc) = adapter_frame(&bytes);
    let mut constrained = compiled.actor_with_limits(limits);
    let error = constrained
        .call(
            promote,
            (Ranking {
                scores: BTreeMap::new(),
            },),
        )
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
    assert_eq!(
        error.conversion_stage(),
        Some(ConversionStage::Input { index: 0 })
    );
    assert_eq!(
        error
            .location()
            .and_then(|loc| loc.function().declaration.name()),
        Some("from_entries")
    );
    assert_eq!(error.location().unwrap().word_pc(), new_pc);
    assert!(error.to_string().contains("record field scores"), "{error}");
    let stripped = engine.load_bytes(&bytes)?;
    // Restoring a parked frame must leave its banks rooted when from_entries
    // reenters script. The exporter then reads the resulting map on the actor.
    let deliver = stripped.bind_async::<(FutureRoot<Root<Ranking>>,), Ranking>("deliver")?;
    let mut actor = stripped.actor();
    let (input, producer) = actor.pending::<Ranking>()?;
    let delivery = actor.submit(deliver, (&input,))?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    let expected = BTreeMap::from([(8, 5_000_000_000)]);
    assert!(producer.complete(Ranking {
        scores: expected.clone()
    })?);
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    assert_eq!(
        actor.read_outcome(&delivery.outcome().unwrap())?.scores,
        expected
    );

    for program in [compiled, stripped] {
        let promote = program.bind::<(Ranking,), Ranking>("promote")?;
        let input = Ranking {
            scores: BTreeMap::from([(4, 11), (7, 4_294_967_296)]),
        };
        let output = program.actor().call(promote, (input,))?;
        assert_eq!(
            output.scores,
            BTreeMap::from([(4, 11), (7, 4_294_967_297), (8, 4_294_967_298), (9, 14)])
        );
        // Both map conversions execute script around a single scoped receiver loan.
        let settle = program.bind_scoped::<Referee, (Ranking,), Ranking>("settle")?;
        let mut referee = Referee { bonus: 5 };
        let updated = program
            .actor()
            .scope_host(&settle, &mut referee, (output,))?;
        assert_eq!(referee.bonus, 0);
        assert_eq!(updated.scores[&7], 4_294_967_302);
        assert_eq!(updated.scores[&9], 14);
    }
    // An independent producer can supply the identical record and even
    // construct the map while omitting the exporter needed by the host.
    let producer = Engine::builder()
        .with_std_modules([StdModule::Collections])
        .build()?;
    let session = producer.source_session(Some("/"))?;
    let name = "memory:///game/main.kgr";
    session.bind_module(name, ModuleIdentity::root("game"))?;
    let script = include_str!("fixtures/sdk/values/map-constructor.kgr");
    let checked = session.compile_source(SourceFile::new(name, script))?;
    let incomplete =
        export(&checked, Default::default())?.to_bytes(&CancellationToken::default())?;
    let consumer = Engine::builder()
        .with_std_modules([StdModule::Collections])
        .authorize_value::<Ranking>()?
        .build()?;
    let Err(Error::Link(error)) = consumer.load_bytes(&incomplete) else {
        panic!("the exporter is absent from the stripped program");
    };
    assert!(
        matches!(&*error, LinkError::RecordCollection { operation: "to_entries", demand }
        if demand.field == "scores" && demand.owner.name() == Some("Ranking")),
        "{error}"
    );
    let program = consumer.compile_module("game", script)?;
    let build = program.bind::<(Vec<(i32, i64)>,), Ranking>("build")?;
    program.reload_source(script)?;
    let board = program.actor().call(build, (vec![(2, 3), (2, 7)],))?;
    assert_eq!(board.scores, BTreeMap::from([(2, 7)]));
    Ok(())
}

#[cfg(feature = "derive")]
#[test]
fn script_owned_conversion_needs_exact_authority_including_mutability() -> kagari::Result<()> {
    #[derive(Debug, PartialEq, KagariValue)]
    #[kagari(path = "game::players::Score")]
    struct Score {
        points: i32,
    }

    let source = include_str!("fixtures/sdk/values/script.kgr");
    let unregistered = Engine::builder()
        .build()?
        .compile_module("game::players", source)?;
    assert!(matches!(
        unregistered.bind::<(Score,), Score>("echo"),
        Err(Error::Bind(BindError::Signature))
    ));
    let engine = Engine::builder().authorize_value::<Score>()?.build()?;
    let program = engine.compile_module("game::players", source)?;
    let echo = program.bind::<(Score,), Score>("echo")?;
    assert_eq!(
        program.actor().call(echo, (Score { points: 4 },))?.points,
        4
    );
    assert!(matches!(
        engine.compile_module(
            "game::players",
            include_str!("fixtures/sdk/values/readonly.kgr")
        ),
        Err(Error::Link(error)) if matches!(*error, LinkError::RecordSchema(ref id) if id.name() == Some("Score"))
    ));
    Ok(())
}

#[cfg(feature = "derive")]
#[test]
fn empty_record_requires_the_exact_struct_category() -> kagari::Result<()> {
    #[derive(Debug, PartialEq, KagariValue)]
    #[kagari(path = "game::players::Marker")]
    struct Marker {}

    let source = include_str!("fixtures/sdk/values/marker.kgr");
    let engine = Engine::builder().authorize_value::<Marker>()?.build()?;
    let program = engine.compile_module("game::players", source)?;
    let echo = program.bind::<(Marker,), Marker>("echo")?;
    assert_eq!(program.actor().call(echo, (Marker {},))?, Marker {});
    let changed = source.replace("pub struct", "pub value struct");
    #[derive(Debug, PartialEq, KagariValue)]
    #[kagari(value_struct, path = "game::players::Marker")]
    struct Empty {}

    let values = Engine::builder().authorize_value::<Empty>()?.build()?;
    assert!(matches!(
        values.compile_module("game::players", source),
        Err(Error::Link(error)) if matches!(*error, LinkError::RecordSchema(ref id) if id.name() == Some("Marker"))
    ));
    let value_program = values.compile_module("game::players", &changed)?;
    let echo = value_program.bind::<(Empty,), Empty>("echo")?;
    assert_eq!(value_program.actor().call(echo, (Empty {},))?, Empty {});
    assert!(matches!(
        engine.compile_module("game::players", &changed),
        Err(Error::Link(error)) if matches!(*error, LinkError::RecordSchema(ref id) if id.name() == Some("Marker"))
    ));
    Ok(())
}

#[test]
fn borrowed_callback_returns_a_structural_result() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("application::text", |m| {
            m.func("split_once", |text: &str, sep: &str| {
                text.split_once(sep)
                    .map(|(left, right)| (left.to_owned(), right.to_owned()))
            })
        })?
        .build()?;
    let program = engine.compile(include_str!("fixtures/sdk/values/split.kgr"))?;
    let run = program.bind::<(), Option<(String, String)>>("run")?;
    assert_eq!(
        program.actor().call(run, ())?,
        Some(("a".into(), "b".into()))
    );
    Ok(())
}

#[cfg(feature = "derive")]
#[test]
fn wide_callbacks_preserve_banks_and_injected_parameters() -> kagari::Result<()> {
    #[derive(Clone, Copy, Debug, NativeType)]
    #[kagari(name = "Counter")]
    struct GameCounter {
        total: i32,
    }

    let engine = Engine::builder()
        .module("game", |m| {
            m.native_type::<GameCounter>()?;
            m.func(
                "seed",
                |a: i32, b: &str, c: i32, d: String, e: i32, f: &str, g: i32, h: String| {
                    assert_eq!([a, c, e, g], [1, 3, 5, 7]);
                    assert_eq!(
                        [b, d.as_str(), f, h.as_str()],
                        ["two", "four", "six", "eight"]
                    );
                    a + c + e + g
                },
            )?;
            m.func_with_ctx(
                "counter",
                |cx: &mut NativeCtx<'_, '_>,
                 seed: i32,
                 a: i32,
                 b: i32,
                 c: i32,
                 d: i32,
                 e: i32,
                 f: i32,
                 g: i32| {
                    assert_eq!([a, b, c, d, e, f, g], [2, 3, 4, 5, 6, 7, 8]);
                    cx.alloc_payload(GameCounter { total: seed + g })
                },
            )?;
            m.method(
                "add",
                |cancel: &CancellationToken,
                 counter: &mut GameCounter,
                 x1: i32,
                 x2: i32,
                 x3: i32,
                 x4: i32,
                 x5: i32,
                 x6: i32,
                 x7: i32,
                 x8: i32,
                 x9: i32,
                 x10: i32,
                 x11: i32,
                 x12: i32,
                 x13: i32,
                 x14: i32,
                 x15: i32,
                 x16: i32| {
                    assert!(cancel.check().is_ok());
                    assert_eq!(
                        [
                            x1, x2, x3, x4, x5, x6, x7, x8, x9, x10, x11, x12, x13, x14, x15, x16
                        ],
                        [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
                    );
                    counter.total += x16;
                    counter.total
                },
            )
        })?
        .build()?;
    let bytes = engine.export_bytes(include_str!("fixtures/sdk/values/wide-callbacks.kgr"))?;
    let program = engine.load_bytes(&bytes)?;
    let run = program.bind::<(
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
    ), i32>("run")?;
    assert_eq!(
        program
            .actor()
            .call(run, (1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16))?,
        40
    );
    Ok(())
}

#[test]
fn context_callbacks_use_actor_data_without_host_handles() -> kagari::Result<()> {
    #[derive(Default)]
    struct Room {
        score: Cell<i32>,
        lease: Arc<()>,
    }

    let engine = Engine::builder()
        .module("game", |module| {
            module.func_with_ctx("add_score", |cx: &mut NativeCtx<'_, '_>, n: i32| {
                if n != 0 {
                    *cx.actor_data_mut::<Room>()?.score.get_mut() += n;
                }
                Ok::<_, NativeFault>(cx.actor_data::<Room>()?.score.get())
            })
        })?
        .build()?;
    let program = engine.compile(include_str!("fixtures/sdk/actor-data.kgr"))?;
    let reward = program.bind::<(i32,), i32>("reward")?;
    let mut a = program.actor_with_data(Room::default());
    let mut b = program.actor_with_data(Room::default());
    *b.actor_data_mut::<Room>().unwrap().score.get_mut() = 100;
    assert_eq!(a.call(reward, (5,))?, 5);
    assert_eq!(b.call(reward, (5,))?, 105);
    let room = a.actor_data::<Room>().unwrap();
    assert_eq!(room.score.get(), 5);
    let lease = Arc::downgrade(&room.lease);
    drop(a);
    assert!(lease.upgrade().is_none());
    assert_eq!(b.call(reward, (0,))?, 105);

    let unrelated = program.bind::<(), i32>("unrelated")?;
    for (mut actor, amount, message) in [
        (program.actor(), 0, "actor has no data"),
        (program.actor_with_data(()), 1, "actor data type mismatch"),
    ] {
        assert!(actor.actor_data::<Room>().is_none());
        assert!(actor.actor_data_mut::<Room>().is_none());
        let error = actor.call(reward, (amount,)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::HostCallFailure);
        assert_eq!(error.to_string(), NativeFault::Failed(message).to_string());
        assert_eq!(actor.call(unrelated, ())?, 42);
    }
    Ok(())
}

#[test]
fn input_failure_prevents_entry_and_output_failure_preserves_one_write() -> kagari::Result<()> {
    let defaults = RuntimeLimits::default();
    assert_eq!(defaults.max_stack_bytes, 8 * 1024 * 1024);
    assert_eq!(defaults.max_heap_bytes, usize::MAX);
    let engine = Engine::builder()
        .with_runtime_limits(RuntimeLimits {
            max_stack_bytes: 1,
            ..defaults
        })
        .with_conversion_limits(ConversionLimits {
            max_string_bytes: 4,
            ..ConversionLimits::default()
        })
        .build()?;
    let program = engine.compile(include_str!("fixtures/sdk/values/effects.kgr"))?;
    let write = program.bind::<(String,), String>("write")?;
    let calls = program.bind::<(), i32>("calls")?;
    let dedicated_default = program.fixed_actor();
    let overrides = RuntimeLimits {
        max_heap_bytes: 4096,
        ..defaults
    };
    let dedicated = program.fixed_actor_with_limits(overrides);
    let pinned = program.fixed_actor_with_data(17u32);
    assert_eq!(pinned.actor_data::<u32>(), Some(&17));
    for mut actor in [
        dedicated,
        program.fixed_actor_with_limits_and_data(overrides, ()),
        program.actor_with_limits(overrides),
        program.actor_with_limits_and_data(overrides, ()),
    ] {
        let err = actor.call(write, ("12345".into(),)).unwrap_err();
        assert_eq!(
            err.conversion_stage(),
            Some(ConversionStage::Input { index: 0 })
        );
        assert_eq!(err.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        assert_eq!(actor.call(calls, ())?, 0);
        let err = actor.call(write, ("ok".into(),)).unwrap_err();
        assert_eq!(err.conversion_stage(), Some(ConversionStage::Output));
        assert_eq!(err.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        assert_eq!(actor.call(calls, ())?, 1);
    }
    for mut actor in [
        dedicated_default,
        program.actor(),
        program.actor_with_data(()),
    ] {
        assert_eq!(
            actor.call(calls, ()).unwrap_err().kind(),
            RuntimeErrorKind::StackOverflow
        );
    }
    Ok(())
}

#[test]
fn typed_tick_executes_unit_loops_and_discarded_break_operands_once() -> kagari::Result<()> {
    let program = Engine::builder()
        .build()?
        .compile(include_str!("fixtures/sdk/values/game-tick.kgr"))?;
    let tick = program.bind::<(f32, bool, bool, bool, bool), i32>("tick")?;
    let mut actor = program.actor();
    for (left, right, launch, nudge, expected) in [
        (false, false, false, false, 0),
        (true, false, true, false, 1),
        (false, true, true, false, 2),
        (false, false, true, true, 3),
        (false, false, true, false, 42),
    ] {
        assert_eq!(
            actor.call(tick, (0.016, left, right, launch, nudge))?,
            expected
        );
    }
    Ok(())
}

#[test]
fn dynamic_calls_accept_signatures_wider_than_typed_adapters() -> kagari::Result<()> {
    let params = (1..=17)
        .map(|i| format!("x{i}: i32"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!("pub fn wide({params}) -> i32 {{ x1 * 100 + x17 }}");
    let program = Engine::builder().build()?.compile(&source)?;
    let wide = program.function("wide")?;
    let args = (1..=17).map(Value::I32).collect::<Vec<_>>();
    assert!(matches!(
        program.actor().call_dynamic(&wide, &args)?,
        Value::I32(117)
    ));
    Ok(())
}

#[test]
fn dynamic_rejection_precedes_script_effects_and_the_handle_remains_reusable() -> kagari::Result<()>
{
    let program = Engine::builder()
        .build()?
        .compile(include_str!("fixtures/sdk/values/effects.kgr"))?;
    let add = program.function("add")?;
    assert!(matches!(
        program.function("non_numeric"),
        Err(Error::Bind(BindError::Signature))
    ));
    let calls = program.bind::<(), i32>("calls")?;
    let mut actor = program.actor();
    let snapshot = actor.call_dynamic(&program.function("snapshot")?, &[])?;
    assert_eq!(actor.borrow_dynamic_array::<i32>(&snapshot)?, &[0]);
    assert_eq!(
        actor
            .call_dynamic(&add, &[Value::I32(1)])
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ArgumentCountMismatch {
            expected: 2,
            actual: 1
        }
    );
    assert_eq!(
        actor
            .call_dynamic(&add, &[Value::I32(1), Value::Bool(true)])
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::ArgumentTypeMismatch {
            index: 1,
            expected: ValType::I32,
            actual: ValType::Bool
        }
    );
    assert_eq!(actor.call(calls, ())?, 0);
    assert!(matches!(
        actor.call_dynamic(&add, &[Value::I32(1), Value::I32(2)])?,
        Value::I32(3)
    ));
    assert_eq!(actor.call(calls, ())?, 1);
    assert!(matches!(
        actor.call_dynamic(&add, &[Value::I32(-2), Value::I32(1)])?,
        Value::I32(-1)
    ));
    assert_eq!(actor.call(calls, ())?, 2);
    Ok(())
}

#[test]
fn dynamic_struct_lease_survives_collection_only_in_its_actor() -> kagari::Result<()> {
    let program = Engine::builder()
        .build()?
        .compile(include_str!("fixtures/sdk/values/roots.kgr"))?;
    let make = program.function("make")?;
    let increment = program.function("increment")?;
    let mut actor = program.actor();
    let args = [actor.call_dynamic(&make, &[])?];
    let pair = program.try_function("increment_and_read")?.unwrap();
    assert!(program.try_function("missing")?.is_none());
    let counter = make.return_type().clone();
    pair.check_signature(&[counter.clone(), counter.clone()], &ValType::I32)?;
    assert!(matches!(
        pair.check_signature(&[counter, ValType::String], &ValType::I32),
        Err(BindError::Signature)
    ));
    drop(actor.root("x".repeat(512 * 1024))?);
    assert!(matches!(
        actor.call_dynamic(&increment, &args)?,
        Value::I32(1)
    ));
    assert_eq!(
        program
            .actor()
            .call_dynamic(&increment, &args)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert!(matches!(
        actor.call_dynamic(&increment, &args)?,
        Value::I32(2)
    ));
    let [Value::Struct(root)] = args else {
        panic!("expected Counter")
    };
    let aliases = [Value::Struct(root.clone()), Value::Struct(root.clone())];
    drop(root);
    actor.collect_idle()?;
    for expected in [3, 4] {
        assert!(matches!(actor.call_dynamic(&pair, &aliases)?, Value::I32(n) if n == expected));
    }
    Ok(())
}

#[test]
fn dynamic_value_struct_preserves_a_readonly_field_snapshot() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let bytes = engine.export_bytes(include_str!("fixtures/sdk/values/reading.kgr"))?;
    let program = engine.load_bytes(&bytes)?;
    let snapshot = program.function("snapshot")?;
    let delta = program.function("delta")?;
    let advance = program.bind::<(i32,), i32>("advance")?;
    let total = program.bind_method::<(), i32>("Reading", "total")?;
    let metadata = program.public_type("Reading", &[]).unwrap();
    assert!(matches!(metadata.ty.kind(), TyKind::ValueStruct(_)));
    assert_eq!(snapshot.return_type(), &ValType::Struct(metadata.ty));
    assert_eq!(metadata.fields.len(), 1);
    let cancel = CancellationToken::default();
    let mut actor = program.actor();
    let old = [actor.call_dynamic(&snapshot, &[])?];
    assert_eq!(actor.call(advance, (7,))?, 49);
    drop(actor.root("x".repeat(512 * 1024))?);
    let Value::Struct(root) = &old[0] else {
        panic!("expected a Reading snapshot")
    };
    let count = root.bind_field::<i32>("count").unwrap();
    assert!(!count.is_mutable());
    assert!(matches!(
        root.bind_field::<i32>("bias"),
        Err(StructFieldBindError::Missing)
    ));
    assert!(matches!(
        actor.set_with_cancel(root, &count, 0, &cancel),
        Err(ReflectionAccessError::ReadOnly)
    ));
    assert_eq!(actor.get(root, &count)?, 40);
    let error = Error::from(actor.set(root, &count, 0).unwrap_err());
    assert!(matches!(error, Error::Reflection(e) if matches!(*e, ReflectionAccessError::ReadOnly)));
    if cfg!(feature = "cancellation") {
        cancel.cancel();
        let error = Error::from(actor.get_with_cancel(root, &count, &cancel).unwrap_err());
        assert!(error.is_cancelled());
    }
    assert_eq!(actor.call_method(root, &total, ())?, 42);
    assert_eq!(
        program
            .actor()
            .call_dynamic(&delta, &old)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert!(matches!(actor.call_dynamic(&delta, &old)?, Value::I32(7)));
    Ok(())
}

#[test]
fn dynamic_string_inputs_retain_their_actor_after_cloning() -> kagari::Result<()> {
    let program = Engine::builder()
        .build()?
        .compile(include_str!("fixtures/sdk/values/effects.kgr"))?;
    let write = program.function("write")?;
    let calls = program.bind::<(), i32>("calls")?;
    let mut actor = program.actor();
    let mut other = program.actor();
    let root = actor.root_string("input")?;
    let args = [Value::StringRoot(root.clone())];
    drop(root);
    actor.collect_idle()?;
    assert_eq!(
        other.call_dynamic(&write, &args).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_eq!(other.call(calls, ())?, 0);
    for _ in 0..2 {
        assert!(
            matches!(actor.call_dynamic(&write, &args)?, Value::String(s) if s == "long result")
        );
    }
    assert_eq!(actor.call(calls, ())?, 2);
    Ok(())
}

#[test]
fn dynamic_string_leases_are_released_when_a_callback_requests_cancellation() -> kagari::Result<()>
{
    let engine = Engine::builder()
        .module("game", |m| {
            m.func_with_ctx("interrupt", |cx: &mut NativeCtx<'_, '_>| {
                cx.cancel().cancel()
            })
        })?
        .build()?;
    let program = engine.compile(include_str!("fixtures/sdk/values/cancel.kgr"))?;
    let consume = program.function("consume")?;
    let mut actor = program.actor_with_limits(RuntimeLimits {
        max_heap_bytes: 96 * 1024,
        ..RuntimeLimits::default()
    });
    let args = [Value::String("x".repeat(64 * 1024))];
    // Each call fits by itself. A leaked temporary root prevents the second one.
    for _ in 0..2 {
        let token = CancellationToken::default();
        let result = actor.call_dynamic_with_cancel(&consume, &args, &token);
        assert!(token.check().is_err());
        if cfg!(feature = "cancellation") {
            assert_eq!(result.unwrap_err().kind(), RuntimeErrorKind::Cancelled);
        } else {
            assert!(matches!(result?, Value::String(text) if text.len() == 64 * 1024));
        }
    }
    Ok(())
}

#[test]
fn root_views_and_owned_snapshots_obey_actor_and_conversion_limits() -> kagari::Result<()> {
    let program = Engine::builder()
        .with_conversion_limits(ConversionLimits {
            max_nodes: 1,
            max_string_bytes: 2,
            ..ConversionLimits::default()
        })
        .build()?
        .compile(include_str!("fixtures/embedding/jit/tiered-closure.kgr"))?;
    let mut actor = program.actor();
    let mut peer = program.actor();
    let array = actor.call(program.bind::<(), ArrayRoot<i32>>("make")?, ())?;
    let text = actor.root_string("abc")?;
    let small = actor.root_string("ok")?;
    let copy: String = actor.snapshot(&small)?;
    assert_eq!(copy, "ok");
    let view: &str = actor.borrow(&text)?;
    assert_eq!(view, "abc");
    let slice: &[i32] = actor.borrow(&array)?;
    assert_eq!(slice, &[5]);
    actor.borrow_mut(&array)?[0] = 9;
    for error in [
        actor.snapshot(&array).unwrap_err(),
        actor.snapshot(&text).unwrap_err(),
    ] {
        assert_eq!(error.conversion_stage(), Some(ConversionStage::Output));
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    }
    for error in [
        peer.snapshot(&array).unwrap_err(),
        peer.snapshot(&text).unwrap_err(),
        peer.borrow(&text).unwrap_err(),
    ] {
        assert_eq!(error.kind(), RuntimeErrorKind::StaleHandle);
    }
    if cfg!(feature = "cancellation") {
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert_eq!(
            actor
                .snapshot_with_cancel(&array, &cancel)
                .unwrap_err()
                .kind(),
            RuntimeErrorKind::Cancelled
        );
    }
    assert_eq!(actor.borrow(&array)?, &[9]);
    Ok(())
}
