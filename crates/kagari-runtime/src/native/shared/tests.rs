//! A projected skill can outlive both the table handle and its originating thread.

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    ptr,
    sync::Arc,
    thread,
};

use kagari_derive::{KagariValue, SharedType};

use super::{
    Shared, Snapshot,
    collections::{
        SharedList, SharedMap, SharedSet,
        sources::{ListView, MapView, SetView, SharedListSource, SharedMapSource, SharedSetSource},
    },
};

#[derive(KagariValue, SharedType)]
struct Skill {
    price: i32,
    name: String,
}

#[derive(SharedType)]
struct Table {
    skills: BTreeMap<i32, VecDeque<Skill>>,
    enabled: HashSet<i32>,
}

#[test]
fn nested_projection_retains_only_the_original_allocation() {
    let table = Arc::new(Table {
        skills: BTreeMap::from([(
            7,
            VecDeque::from([Skill {
                price: 42,
                name: "传送".into(),
            }]),
        )]),
        enabled: HashSet::from([7]),
    });
    let root = Arc::downgrade(&table);
    let name = thread::spawn(move || {
        let config = Shared::from_arc(table.clone());
        let enabled = SharedSet::from(config.project(Table::shared_enabled()));
        assert!(enabled.contains(&7));
        assert!(!enabled.contains(&9));
        let groups = SharedMap::from(config.project(Table::shared_skills()));
        assert!(groups.get(&9).is_none());
        let skills = SharedList::from(groups.get(&7).unwrap());
        assert_eq!(skills.len(), 1);
        assert!(skills.get(u64::MAX).is_none());
        let skill = skills.get(0).unwrap();
        assert!(ptr::eq(skill.as_ref(), &table.skills[&7][0]));
        assert_eq!(*skill.project(Skill::shared_price()).as_ref(), 42);
        skill.project(Skill::shared_name())
    })
    .join()
    .unwrap();

    assert_eq!(root.strong_count(), 1);
    let peer = name.clone();
    drop(name);
    assert_eq!(peer.as_ref(), "传送");
    assert!(ptr::eq(
        peer.as_ref(),
        &root.upgrade().unwrap().skills[&7][0].name
    ));
    drop(peer);
    assert!(root.upgrade().is_none());
}

#[derive(SharedType)]
struct Catalog {
    rows: [Skill; 1],
}

#[test]
fn contiguous_projection_retains_inline_rows_across_threads() {
    let catalog = Arc::new(Catalog {
        rows: [Skill {
            price: 17,
            name: "Heal".into(),
        }],
    });
    let weak = Arc::downgrade(&catalog);
    let source = Shared::from_arc(catalog);
    let rows = SharedList::from(source.project(Catalog::shared_rows()));
    let peer = rows.clone();
    assert!(ptr::eq(
        rows.get(0).unwrap().as_ref(),
        &source.as_ref().rows[0]
    ));
    drop(source);
    drop(rows);
    let row = thread::spawn(move || {
        assert_eq!(peer.get(0).unwrap().as_ref().price, 17);
        peer.get(0).unwrap()
    })
    .join()
    .unwrap();
    assert_eq!(weak.strong_count(), 1);
    assert_eq!(row.as_ref().name, "Heal");
    drop(row);
    assert!(weak.upgrade().is_none());
}

#[test]
fn lists_preserve_slice_bounds_zsts_and_wrapped_deque_order() {
    for empty in [
        SharedList::from(Shared::new(Vec::<i32>::new())),
        SharedList::from(Shared::new(Box::<[i32]>::default())),
        SharedList::from(Shared::new([0i32; 0])),
    ] {
        assert!(empty.is_empty());
        assert!(empty.get(0).is_none());
        assert!(empty.get(u64::MAX).is_none());
    }
    let units = SharedList::from(Shared::new([(); 3]));
    assert_eq!(units.len(), 3);
    assert!(units.get(2).is_some());
    assert!(units.get(3).is_none());
    let mut deque = VecDeque::from([0, 1, 2]);
    deque.pop_front();
    deque.push_back(3);
    assert!(!deque.as_slices().1.is_empty());
    for list in [
        SharedList::from(Shared::new(vec![1, 2, 3])),
        SharedList::from(Shared::new(vec![1, 2, 3].into_boxed_slice())),
        SharedList::from(Shared::new(deque)),
    ] {
        let child = list.get(2).unwrap();
        assert_eq!(*list.get(0).unwrap().as_ref(), 1);
        assert!(list.get(u64::MAX).is_none());
        assert!(list.get(3).is_none());
        assert!(ptr::eq(child.as_ref(), list.get(2).unwrap().as_ref()));
        drop(list);
        assert_eq!(*child.as_ref(), 3);
    }
}

struct Rows<T, const N: usize, const SLICE: bool>([T; N]);

// SAFETY: all elements are immutable snapshots stored inline.
unsafe impl<T: Snapshot, const N: usize, const SLICE: bool> Snapshot for Rows<T, N, SLICE> {}

// SAFETY: both lookup routes borrow the same stable array in source order.
unsafe impl<T: Snapshot, const N: usize, const SLICE: bool> SharedListSource for Rows<T, N, SLICE> {
    type Item = T;

    fn len(&self) -> usize {
        N
    }

    fn get(&self, index: usize) -> Option<&T> {
        self.0.get(index)
    }

    fn as_slice(&self) -> Option<&[T]> {
        SLICE.then_some(&self.0)
    }
}

#[derive(SharedType)]
struct Group {
    name: String,
    rows: ListView<Rows<Skill, 1, true>>,
}

// SAFETY: the lookup key only selects an inline field of this group.
unsafe impl SharedMapSource for Group {
    type Key = String;
    type Value = ListView<Rows<Skill, 1, true>>;

    fn len(&self) -> usize {
        1
    }

    fn get(&self, key: &String) -> Option<&Self::Value> {
        (key == &self.name).then_some(&self.rows)
    }
}

// SAFETY: queries only inspect the immutable group name.
unsafe impl SharedSetSource for Group {
    type Item = String;

    fn len(&self) -> usize {
        1
    }

    fn contains(&self, item: &String) -> bool {
        item == &self.name
    }
}

fn group() -> Group {
    Group {
        name: "magic".into(),
        rows: ListView(Rows([Skill {
            name: "Ice".into(),
            price: 31,
        }])),
    }
}

#[test]
fn custom_sources_keep_nested_elements_alive_across_threads() {
    let table = Arc::new(vec![MapView(group())]);
    let weak = Arc::downgrade(&table);
    let entries = SharedList::from(Shared::from_arc(table.clone()));
    let map = SharedMap::from(entries.get(0).unwrap());
    let keys = SharedSet::from(Shared::new(SetView(group())));
    let name = String::from("magic");
    let other = String::from("missing");
    assert_eq!(keys.len(), 1);
    assert!(keys.contains(&name));
    assert!(!keys.contains(&other));
    assert_eq!(map.len(), 1);
    assert!(map.contains_key(&name));
    assert!(map.get(&other).is_none());
    let rows = SharedList::from(map.get(&name).unwrap());
    drop((entries, map, name));
    let skill = rows.get(0).unwrap();
    assert!(ptr::eq(skill.as_ref(), &table[0].0.rows.0.0[0]));
    drop((rows, table));
    assert_eq!(weak.strong_count(), 1);
    thread::spawn(move || {
        assert_eq!(skill.as_ref().price, 31);
        drop(skill);
    })
    .join()
    .unwrap();
    assert!(weak.upgrade().is_none());
}

#[test]
fn custom_lists_check_slice_and_fallback_bounds_including_zero_sized_items() {
    fn check<const SLICE: bool>() {
        let empty = SharedList::from(Shared::new(ListView(Rows::<i32, 0, SLICE>([]))));
        assert!(empty.is_empty());
        assert!(empty.get(0).is_none());
        let units = SharedList::from(Shared::new(ListView(Rows::<_, 3, SLICE>([(); 3]))));
        assert_eq!(units.len(), 3);
        assert!(units.get(2).is_some());
        assert!(units.get(3).is_none());
        assert!(units.get(u64::MAX).is_none());
        let owner = Shared::new(ListView(Rows::<_, 2, SLICE>([7, 23])));
        let values = SharedList::from(owner.clone());
        let last = values.get(1).unwrap();
        assert!(ptr::eq(last.as_ref(), &owner.as_ref().0.0[1]));
        drop((values, owner));
        assert_eq!(*last.as_ref(), 23);
    }

    check::<true>();
    check::<false>();
}
