//! A projected skill can outlive both the table handle and its originating thread.

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    ptr,
    sync::Arc,
    thread,
};

use kagari_derive::{KagariValue, SharedType};

use super::{
    Shared,
    collections::{SharedList, SharedMap, SharedSet},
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
