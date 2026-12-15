//! A retained Native snapshot follows script updates independently of table updates.

use std::{
    collections::BTreeMap,
    ptr,
    sync::{Arc, RwLock, mpsc},
    thread,
};

use kagari::{
    Error, RuntimeErrorKind,
    advanced::{
        BindError, CancellationToken, ConversionLimits, ConversionStage, FutureRoot, NativeRoot,
    },
    prelude::*,
};
use kagari_bytecode::artifact::CompactArtifact;

const V1: &str = include_str!("../fixtures/sdk/values/shared-v1.kgr");
const V2: &str = include_str!("../fixtures/sdk/values/shared-v2.kgr");
const MISSING: &str = include_str!("../fixtures/sdk/values/shared-missing.kgr");

#[derive(KagariValue, SharedType)]
struct Skill {
    damage: i32,
}

fn collect(actor: &mut Runtime) -> kagari::Result<()> {
    // Each string fits alone. The second requires a collection under this actor's limit.
    for _ in 0..2 {
        drop(actor.root("x".repeat(64 * 1024))?);
    }
    Ok(())
}

#[test]
fn retained_skill_uses_new_code_but_keeps_its_original_table() -> kagari::Result<()> {
    let original = Arc::new(BTreeMap::from([(7, Skill { damage: 11 })]));
    let previous = Arc::downgrade(&original);
    let table = Arc::new(RwLock::new(SharedMap::from(Shared::from_arc(original))));
    let lookup = table.clone();
    let engine = Engine::builder()
        .module("game", |m| {
            m.shared_type::<Skill>()?;
            m.method("Skill", "damage_at", |s: &Skill, level: i32| {
                s.damage * level
            })?;
            m.func("get_skill", move |id: i32| -> Option<Shared<Skill>> {
                lookup.read().unwrap().get(&id)
            })
        })?
        .module("data", |m| m.value_type::<Skill>())?
        .build()?;
    let program = engine.compile(V1)?.into_shared();
    let remember = program.bind::<(i32,), ()>("remember")?;
    let damage = program.bind::<(Skill,), i32>("damage")?;
    let mut actor = program.actor_with_limits(RuntimeLimits {
        max_heap_bytes: 96 * 1024,
        ..RuntimeLimits::default()
    });
    actor.call(remember, (7,))?;
    assert_eq!(actor.call(damage, (Skill { damage: 5 },))?, 22);
    program.reload_source(V2)?;
    assert_eq!(actor.call(damage, (Skill { damage: 5 },))?, 33);

    let rejected = program.reload_source(MISSING).unwrap_err();
    let report = rejected.diagnostics().expect("missing Native field");
    assert!(
        report.records().iter().any(|record| {
            record.code == "E0101"
                && record.span.and_then(|span| report.excerpt(span)) == Some("skill.mana_cost")
        }),
        "{report:?}"
    );

    *table.write().unwrap() =
        SharedMap::from(Shared::new(BTreeMap::from([(7, Skill { damage: 17 })])));
    collect(&mut actor)?;
    assert!(previous.upgrade().is_some());
    assert_eq!(actor.call(damage, (Skill { damage: 5 },))?, 33);

    // A different actor running stripped code looks up the replacement.
    let bytes = engine.export_bytes(V2)?;
    assert!(
        CompactArtifact::from_bytes(&bytes, &CancellationToken::default())?
            .source_package()
            .is_none()
    );
    let stripped = engine.load_bytes(&bytes)?;
    let mut fresh = stripped.actor();
    fresh.call(stripped.bind::<(i32,), ()>("remember")?, (7,))?;
    assert_eq!(
        fresh.call(
            stripped.bind::<(Skill,), i32>("damage")?,
            (Skill { damage: 5 },)
        )?,
        51
    );

    actor.call(remember, (0,))?;
    collect(&mut actor)?;
    assert_eq!(previous.strong_count(), 0);
    assert_eq!(actor.call(damage, (Skill { damage: 5 },))?, 5);
    Ok(())
}

#[derive(KagariValue)]
struct Order {
    offer: Shared<Skill>,
}

#[test]
fn an_async_order_returns_the_original_snapshot_to_a_different_actor() -> kagari::Result<()> {
    let (tx, rx) = mpsc::channel();
    let engine = Engine::builder()
        .module("shop", |m| {
            m.value_type::<Order>()?;
            m.shared_type::<Skill>()?;
            m.method(
                "Skill",
                "fits",
                |cancel: &CancellationToken,
                 skill: &Skill,
                 level: i32,
                 unit: &str,
                 cap: Shared<Skill>| {
                    cancel.check().unwrap();
                    unit == "hp" && skill.damage * level <= cap.as_ref().damage
                },
            )?;
            m.pending_func(
                "quote",
                move |done: Completion<Shared<Skill>>, _: CancellationToken, order: Order| {
                    tx.send((order.offer, done)).unwrap();
                    Ok(())
                },
            )
        })?
        .build()?;
    let bytes = engine.export_bytes(include_str!("../fixtures/sdk/values/shared-order.kgr"))?;
    let program = engine.load_bytes(&bytes)?;
    let buy =
        program.bind_async::<(Order, FutureRoot<Root<Shared<Skill>>>), Shared<Skill>>("buy")?;
    #[derive(Clone, Copy, Debug, NativeType)]
    #[kagari(path = "shop::Skill")]
    struct Editable(i32);

    assert!(matches!(
        program.bind::<(NativeRoot<Editable>,), Shared<Skill>>("echo"),
        Err(Error::Bind(BindError::Signature))
    ));
    let echo = program.bind::<(Shared<Skill>,), Shared<Skill>>("echo")?;
    let mut actor = program.actor();
    let owner = Arc::new(Skill { damage: 4 });
    let order = Order {
        offer: Shared::from_arc(owner.clone()),
    };
    let (limit, cap) = actor.pending::<Shared<Skill>>()?;
    let task = actor.submit(buy, (order, &limit))?;
    assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
    let (offer, done) = rx.try_recv().unwrap();
    assert!(ptr::eq(owner.as_ref(), offer.as_ref()));
    thread::spawn(move || {
        assert!(done.complete(offer).unwrap());
        assert!(cap.complete(Shared::new(Skill { damage: 9 })).unwrap());
    })
    .join()
    .unwrap();
    assert_eq!(actor.drive_ready()?, DriveStatus::Idle);
    let reply = actor.read_outcome(&task.outcome().unwrap())?;
    drop(actor);
    let retained = program.actor().call(echo, (reply,))?;
    assert!(ptr::eq(owner.as_ref(), retained.as_ref()));
    Ok(())
}

#[derive(SharedType)]
struct Entry {
    skill: Skill,
    title: String,
    #[kagari(skip)]
    hidden: i32,
}

#[test]
fn snapshot_fields_materialize_only_the_requested_member() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("config", |m| {
            m.shared_type::<Entry>()?;
            m.shared_type::<Skill>()
        })?
        .build()?;
    let invalid = engine
        .compile(include_str!("../fixtures/sdk/values/snapshot-write.kgr"))
        .err()
        .expect("readonly projections");
    let report = invalid.diagnostics().expect("field errors");
    let fields = report
        .records()
        .iter()
        .filter_map(|item| Some((item.code.as_str(), report.excerpt(item.span?)?)))
        .collect::<Vec<_>>();
    assert_eq!(
        fields,
        [("E0217", "entry.skill.damage"), ("E0101", "entry.hidden")]
    );

    let source = include_str!("../fixtures/sdk/values/snapshot.kgr");
    let program = engine.load_bytes(&engine.export_bytes(source)?)?;
    let select = program.bind::<(Shared<Entry>,), Shared<Skill>>("select")?;
    let title = program.bind::<(Shared<Entry>,), String>("title")?;
    let owner = Arc::new(Entry {
        skill: Skill { damage: 10 },
        title: "Rune".to_owned(),
        hidden: 7,
    });
    let entry = Shared::from_arc(owner.clone());
    let mut actor = program.actor().with_conversion_limits(ConversionLimits {
        max_string_bytes: 3,
        ..ConversionLimits::default()
    });
    let selected = actor.call(select, (entry.clone(),))?;
    assert!(ptr::eq(selected.as_ref(), &owner.skill));
    let error = actor.call(title, (entry.clone(),)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(error.conversion_stage(), Some(ConversionStage::Output));
    let span = error.location().unwrap().source().unwrap().span();
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "entry.title"
    );
    assert_eq!(program.actor().call(title, (entry,))?, "Rune");
    Ok(())
}
