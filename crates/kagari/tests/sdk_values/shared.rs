//! A retained Native snapshot follows script updates independently of table updates.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process, ptr,
    sync::{Arc, RwLock, mpsc},
    thread,
};

#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::JitMode;
use kagari::{
    Error, RuntimeErrorKind,
    advanced::{
        ArtifactOptions, BindError, CancellationToken, ConversionLimits, ConversionStage,
        FutureRoot, InstallError, NativeRoot, PackageBuildSet, SourceSession,
        package::ProjectInputs,
    },
    engine::source::export,
    prelude::*,
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_package::filesystem::FilesystemSources;
use kagari_runtime::compact::NativeLinkFault;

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
    // Allocation pressure alone need not reclaim an older Native handle.
    actor.collect_idle()?;
    Ok(())
}

fn skill_engine(lookup: Arc<RwLock<SharedMap<i32, Skill>>>) -> kagari::Result<Engine> {
    Engine::builder()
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
        .build()
}

#[test]
fn retained_skill_uses_new_code_but_keeps_its_original_table() -> kagari::Result<()> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("skills-{}", process::id()));
    let manifest = root.join("Kagari.toml");
    let formula = root.join("src/lib.kgr");
    fs::create_dir_all(root.join("src"))?;
    fs::write(&manifest, "[package]\nname='skills'\nversion='1.0.0'\n")?;
    fs::write(&formula, V1)?;
    let files = FilesystemSources::new(&root).unwrap();
    let cancel = CancellationToken::default();
    let capture = |session: &SourceSession| {
        let inputs = ProjectInputs::load(&files, "", &Default::default(), &cancel).unwrap();
        PackageBuildSet::capture(session, &inputs, &cancel)
    };

    let original = Arc::new(BTreeMap::from([(7, Skill { damage: 11 })]));
    let previous = Arc::downgrade(&original);
    let table = Arc::new(RwLock::new(SharedMap::from(Shared::from_arc(original))));
    let engine = skill_engine(table.clone())?;
    let contract = engine.registered_modules_fingerprint().unwrap();
    let installed = capture(&engine.source_session(Some("/"))?)?;
    let (family, initial) = installed.programs().first_key_value().unwrap();
    let program = engine.compile_package(&manifest)?;
    let remember = program.bind::<(i32,), ()>("remember")?;
    let damage = program.bind::<(Skill,), i32>("damage")?;
    let mut actor = program.actor_with_limits(RuntimeLimits {
        max_heap_bytes: 96 * 1024,
        ..RuntimeLimits::default()
    });
    actor.call(remember, (7,))?;
    assert_eq!(actor.call(damage, (Skill { damage: 5 },))?, 22);

    // Rebuild the provider independently after replacing just the table.
    *table.write().unwrap() =
        SharedMap::from(Shared::new(BTreeMap::from([(7, Skill { damage: 17 })])));
    let producer = skill_engine(table)?;
    assert_eq!(producer.registered_modules_fingerprint(), Some(contract));
    let session = producer.source_session(Some("/"))?;
    let replaced = capture(&session)?;
    assert_eq!(
        replaced.programs()[family].fingerprint(),
        initial.fingerprint()
    );
    let changes = replaced.changes_since(&installed);
    assert!(changes.rebuild.is_empty() && changes.removed.is_empty());
    let mut current = program.actor();
    current.call(remember, (7,))?;
    assert_eq!(current.call(damage, (Skill { damage: 5 },))?, 34);
    assert_eq!(actor.call(damage, (Skill { damage: 5 },))?, 22);

    fs::write(&formula, V2)?;
    let edited = capture(&session)?;
    let changes = edited.changes_since(&replaced);
    assert_eq!(changes.rebuild, BTreeSet::from([family.clone()]));
    assert!(changes.removed.is_empty());
    let next = &edited.programs()[family];
    let checked = session.compile_package(next.sources(), &cancel)?;
    assert_eq!(checked.package_fingerprint(), Some(next.fingerprint()));
    assert_ne!(
        next.sources().fingerprint(),
        initial.sources().fingerprint()
    );
    let artifact = export(
        &checked,
        ArtifactOptions {
            retain_source: true,
            ..Default::default()
        },
    )?;
    let packages = artifact.to_packages(&cancel)?;
    let attached = &packages[0].bytes;
    let dependencies: Vec<_> = packages[1..]
        .iter()
        .map(|item| item.bytes.as_slice())
        .collect();
    assert!(
        CompactArtifact::from_bytes_with_dependencies(attached, &dependencies, &cancel)?
            .source_package()
            .unwrap()
            .documents
            .iter()
            .any(|document| document.text == V2)
    );
    // An independent V2 export omits damage_at. The live program keeps
    // the original importer grant even after its last source call disappears.
    assert!(
        !artifact
            .program()
            .program()
            .modules
            .iter()
            .flat_map(|m| &m.native_imports)
            .any(|import| import.instance.declaration.name() == Some("damage_at"))
    );
    assert_eq!(actor.call(damage, (Skill { damage: 5 },))?, 22);
    program.reload_package()?;
    assert_eq!(actor.call(damage, (Skill { damage: 5 },))?, 33);
    assert_eq!(current.call(damage, (Skill { damage: 5 },))?, 51);

    let rejected = program
        .reload_files([("src/lib.kgr", MISSING)])
        .unwrap_err();
    let report = rejected.diagnostics().expect("missing Native field");
    assert!(
        report.records().iter().any(|record| {
            record.code == "E0101"
                && record.span.and_then(|span| report.excerpt(span)) == Some("skill.mana_cost")
        }),
        "{report:?}"
    );

    collect(&mut actor)?;
    assert!(previous.upgrade().is_some());
    assert_eq!(actor.call(damage, (Skill { damage: 5 },))?, 33);

    // A different actor running stripped code looks up the replacement.
    let stripped = artifact.without_source_package().to_packages(&cancel)?;
    let bytes = &stripped[0].bytes;
    let deps: Vec<_> = stripped[1..]
        .iter()
        .map(|item| item.bytes.as_slice())
        .collect();
    assert!(
        CompactArtifact::from_bytes_with_dependencies(bytes, &deps, &cancel)?
            .source_package()
            .is_none()
    );
    let stripped = engine.load(ArtifactInput::bytes(bytes).with_dependencies(&deps))?;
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

    // An attached deployment still has no checked package replay context.
    let compatible =
        engine.load(ArtifactInput::bytes(attached).with_dependencies(&dependencies))?;
    assert!(matches!(
        compatible.reload_package(),
        Err(Error::MissingCompilationContext)
    ));
    Ok(())
}

#[derive(HostType)]
struct Buyer {
    reserved: i32,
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
            m.host_type::<Buyer>()?;
            m.method(
                "Buyer",
                "reserve",
                |buyer: &mut Buyer, skill: Shared<Skill>| {
                    buyer.reserved += skill.as_ref().damage;
                    Some(skill)
                },
            )?;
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
    let mut other = program.actor();
    let retained = other.call(echo, (reply,))?;
    let reserve =
        program.bind_scoped::<Buyer, (Shared<Skill>,), Option<Shared<Skill>>>("reserve")?;
    let mut buyer = Buyer { reserved: 0 };
    let returned = other
        .scope_host(&reserve, &mut buyer, (retained,))?
        .unwrap();
    assert_eq!(buyer.reserved, 4);
    assert!(ptr::eq(owner.as_ref(), returned.as_ref()));

    // An identical script path and opaque layout cannot authorize a mutable
    // actor-local Native root in the same structural result position.
    let invalid = Engine::builder()
        .module("shop", |m| {
            m.host_type::<Buyer>()?;
            m.native_type::<Editable>()?;
            m.method(
                "Buyer",
                "reserve",
                |_: &mut Buyer| -> Option<NativeRoot<Editable>> { None },
            )
        })?
        .build();
    assert!(matches!(invalid, Err(Error::Installation(error))
        if matches!(*error, InstallError::Native { source: NativeLinkFault::Mismatch, ref declaration }
            if declaration.name() == Some("reserve"))));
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

#[derive(SharedType)]
struct Table {
    prices: Box<[i32]>,
    labels: BTreeMap<String, String>,
    skills: BTreeMap<i32, Vec<Skill>>,
    unlocked: BTreeSet<i32>,
}

#[test]
fn actors_read_the_same_nested_skill_by_lookup_and_index() -> kagari::Result<()> {
    type Inventory = (u64, u64, bool, Option<(u64, bool)>);
    let engine = Engine::builder()
        .module("game", |m| {
            m.shared_type::<Table>()?;
            m.shared_type::<Skill>()
        })?
        .build()?;
    let source = include_str!("../fixtures/sdk/values/shared-collections.kgr");
    let program = engine.load_bytes(&engine.export_bytes(source)?)?;
    let inventory = program.bind::<(Shared<Table>, i32), Inventory>("inventory")?;
    let select =
        program.bind::<(Shared<Table>, i32, u64, bool), Option<Shared<Skill>>>("select")?;
    let label = program.bind::<(Shared<Table>, bool), Option<String>>("label")?;
    let table = Shared::new(Table {
        prices: Box::new([3, 19]),
        labels: BTreeMap::from([("en".into(), "Fire".into())]),
        skills: BTreeMap::from([
            (7, vec![Skill { damage: 5 }, Skill { damage: 22 }]),
            (8, vec![]),
        ]),
        unlocked: BTreeSet::from([7, 9, 10]),
    });
    let mut limited = program.actor().with_conversion_limits(ConversionLimits {
        max_string_bytes: 3,
        ..ConversionLimits::default()
    });
    for (long_key, stage) in [
        (true, ConversionStage::Input { index: 1 }),
        (false, ConversionStage::Output),
    ] {
        let error = limited.call(label, (table.clone(), long_key)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        assert_eq!(error.conversion_stage(), Some(stage));
        let span = error.location().unwrap().source().unwrap().span();
        assert_eq!(
            &source[span.start as usize..span.end as usize],
            "table.labels.get(key)"
        );
    }
    assert_eq!(
        program
            .actor()
            .call(label, (table.clone(), false))?
            .as_deref(),
        Some("Fire")
    );
    let price = program.bind::<(Shared<Table>, u64, bool), Option<i32>>("price")?;
    assert_eq!(limited.call(price, (table.clone(), 1, true))?, Some(19));
    assert_eq!(limited.call(price, (table.clone(), 1, false))?, Some(19));
    assert_eq!(limited.call(price, (table.clone(), u64::MAX, false))?, None);
    let error = limited
        .call(price, (table.clone(), u64::MAX, true))
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    assert_eq!(error.conversion_stage(), None);
    let span = error.location().unwrap().source().unwrap().span();
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "prices[index]"
    );
    let retained = thread::scope(|scope| -> kagari::Result<_> {
        let preview = scope.spawn(|| {
            let mut actor = program.actor();
            let lookup = |group, index| (table.clone(), group, index, false);
            assert!(actor.call(select, lookup(9, 0)).unwrap().is_none());
            assert!(actor.call(select, lookup(7, u64::MAX)).unwrap().is_none());
            actor.call(select, lookup(7, 1)).unwrap().unwrap()
        });

        let mut actor = program.actor();
        // Distinguish a locked empty group from an unlocked group absent from the table.
        for (group, enabled, slots) in [
            (7, true, Some((2, false))),
            (8, false, Some((0, true))),
            (9, false, None),
        ] {
            assert_eq!(
                actor.call(inventory, (table.clone(), group))?,
                (2, 3, enabled, slots)
            );
        }
        let error = actor
            .call(select, (table.clone(), 7, u64::MAX, true))
            .err()
            .expect("strict indexing traps outside the list");
        assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
        let span = error.location().unwrap().source().unwrap().span();
        assert_eq!(
            &source[span.start as usize..span.end as usize],
            "skills[index]"
        );
        let selected = actor.call(select, (table.clone(), 7, 1, true))?.unwrap();
        assert!(ptr::eq(selected.as_ref(), preview.join().unwrap().as_ref()));
        Ok(selected)
    })?;
    assert!(ptr::eq(retained.as_ref(), &table.as_ref().skills[&7][1]));
    drop(table);
    assert_eq!(retained.as_ref().damage, 22);
    Ok(())
}

#[derive(SharedType)]
struct Gauge {
    amount: i32,
    marker: (),
}

#[test]
fn snapshot_scalars_follow_installation_tags_and_reload() -> kagari::Result<()> {
    let source = include_str!("../fixtures/sdk/values/gauge.kgr");
    let install = || Engine::builder().module("config", |m| m.shared_type::<Gauge>());
    let engine = install()?.build()?;
    let bytes = engine.export_bytes(source)?;
    // An earlier unrelated storage declaration changes the installed tag.
    let other = install()?
        .module("before", |m| m.shared_type::<Skill>())?
        .build()?;
    for (reload, program) in [
        (true, engine.compile(source)?),
        (false, other.load_bytes(&bytes)?),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (
            false,
            install()?
                .with_jit(JitMode::Eager)
                .build()?
                .load_bytes(&bytes)?,
        ),
    ] {
        let read = program.bind::<(Root<Shared<Gauge>>,), i32>("read")?;
        let mut actor = program.actor();
        let owner = Arc::new(Gauge {
            amount: 19,
            marker: (),
        });
        let root = actor.root(Shared::from_arc(owner.clone()))?;
        assert_eq!(actor.call(read, (&root,))?, 19);
        if cfg!(feature = "cancellation") {
            let cancel = CancellationToken::default();
            cancel.cancel();
            let error = actor.call_with_cancel(read, (&root,), &cancel).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
        }
        if reload {
            program.reload_source(&source.replace("gauge.amount", "gauge.amount + 1"))?;
            assert_eq!(actor.call(read, (&root,))?, 20);
        }
        actor.collect_idle()?;
        assert_eq!(Arc::strong_count(&owner), 2);
    }
    Ok(())
}
