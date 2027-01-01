//! A script compiled against standard collections can run with custom storage.

use std::{
    collections::{BTreeMap, BTreeSet},
    ptr,
    sync::Arc,
};

#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::JitMode;
use kagari::{
    RuntimeErrorKind,
    advanced::{
        ListView, MapView, SetView, SharedKey, SharedListSource, SharedMapSource, SharedSetSource,
        Snapshot,
    },
    prelude::*,
};

#[derive(SharedType)]
struct Reward {
    points: i32,
}

#[derive(SharedType)]
#[kagari(name = "Catalog")]
struct Standard {
    groups: Vec<BTreeMap<i32, Reward>>,
    enabled: BTreeSet<i32>,
    costs: Vec<i32>,
    defaults: Vec<i32>,
}

// The same Rust type can implement SharedType and serve as a source.
// Only the nominal field wrapper selects collection semantics.
#[derive(SharedType)]
struct MyMap {
    id: i32,
    reward: Reward,
}

// SAFETY: the only returned value is an inline field of the immutable source.
unsafe impl SharedMapSource for MyMap {
    type Key = i32;
    type Value = Reward;

    fn len(&self) -> usize {
        1
    }

    fn get(&self, id: &i32) -> Option<&Reward> {
        (*id == self.id).then_some(&self.reward)
    }
}

struct Singleton<K: SharedKey>(K);

// SAFETY: only a sealed, immutable snapshot key is stored.
unsafe impl<K: SharedKey> Snapshot for Singleton<K> {}

// SAFETY: membership is a pure comparison against the single stored key.
unsafe impl<K: SharedKey> SharedSetSource for Singleton<K> {
    type Item = K;

    fn len(&self) -> usize {
        1
    }

    fn contains(&self, item: &K) -> bool {
        item == &self.0
    }
}

struct Reversed([i32; 2]);

// SAFETY: the array owns only inline integers.
unsafe impl Snapshot for Reversed {}

// SAFETY: reverse indexing selects an existing member without moving it.
unsafe impl SharedListSource for Reversed {
    type Item = i32;

    fn len(&self) -> usize {
        self.0.len()
    }

    fn get(&self, index: usize) -> Option<&i32> {
        self.0.iter().rev().nth(index)
    }
}

#[derive(SharedType)]
struct Catalog {
    groups: Vec<MapView<MyMap>>,
    enabled: SetView<Singleton<i32>>,
    costs: ListView<Reversed>,
    defaults: Vec<i32>,
}

fn install(
    register: fn(&mut ModuleBuilder) -> kagari::Result<()>,
) -> kagari::Result<EngineBuilder> {
    Engine::builder().module("shop", |m| {
        m.shared_type::<Reward>()?;
        register(m)
    })
}

#[derive(SharedType)]
struct Earlier {
    other: Vec<bool>,
}

#[test]
fn custom_views_share_standard_declarations_across_tag_changes_and_reload() -> kagari::Result<()> {
    let source = include_str!("../fixtures/sdk/values/custom-views.kgr");
    let standard = install(ModuleBuilder::shared_type::<Standard>)?.build()?;
    let bytes = standard.export_bytes(source)?;
    let custom = install(ModuleBuilder::shared_type::<Catalog>)?.build()?;
    assert_eq!(
        standard.registered_modules_fingerprint().unwrap(),
        custom.registered_modules_fingerprint().unwrap(),
    );
    let reordered = install(ModuleBuilder::shared_type::<Catalog>)?
        .module("before", |m| m.shared_type::<Earlier>())?
        .build()?;
    for (reload, jit, program) in [
        (true, false, custom.compile(source)?),
        (false, false, reordered.load_bytes(&bytes)?),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (
            false,
            true,
            install(ModuleBuilder::shared_type::<Catalog>)?
                .with_jit(JitMode::Eager)
                .build()?
                .load_bytes(&bytes)?,
        ),
    ] {
        let cost = program.bind::<(Root<Shared<Catalog>>, u64, bool), i32>("cost")?;
        let select =
            program.bind::<(Root<Shared<Catalog>>, i32), Option<Shared<Reward>>>("select")?;
        let mut actor = program.actor();
        let catalog = Arc::new(Catalog {
            groups: vec![MapView(MyMap {
                id: 7,
                reward: Reward { points: 42 },
            })],
            enabled: SetView(Singleton(7)),
            costs: ListView(Reversed([17, 9])),
            defaults: vec![3, 5],
        });
        let root = actor.root(Shared::from_arc(catalog.clone()))?;
        assert_eq!(actor.call(cost, (&root, 0, false))?, 9);
        assert_eq!(actor.jit_entries(), u64::from(jit));
        assert_eq!(actor.call(cost, (&root, 1, true))?, 5);
        let failure = actor.call(cost, (&root, u64::MAX, false)).unwrap_err();
        assert_eq!(failure.kind(), RuntimeErrorKind::IndexOutOfBounds);
        assert!(actor.call(select, (&root, 8))?.is_none());
        let selected = actor.call(select, (&root, 7))?.unwrap();
        assert!(ptr::eq(selected.as_ref(), &catalog.groups[0].0.reward));
        if reload {
            program.reload_source(&source.replace("prices[index]", "prices[index] + 1"))?;
            assert_eq!(actor.call(cost, (&root, 0, false))?, 10);
            assert!(ptr::eq(
                actor.call(select, (&root, 7))?.unwrap().as_ref(),
                selected.as_ref()
            ));
        }
        drop(root);
        drop(actor);
        drop(catalog);
        assert_eq!(selected.as_ref().points, 42);
    }
    Ok(())
}
