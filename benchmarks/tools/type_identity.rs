//! Decision control for architecture 01. Run with `rustc --edition 2024 --test`.
//! Finite, acyclic struct terms, one operation family and serial publication.
//! Not a Compact verifier, a cost model or an implementation of Kagari handles.
#![forbid(unsafe_code)]

use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Name(&'static str, &'static str); // owner, opaque struct symbol

const WRAP: Name = Name("app", "Wrap");
const PAIR: Name = Name("data", "Pair");

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Kind {
    Object,
    Value,
}

type Ty = Rc<Term>;

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Term {
    I32,
    U32,
    Struct(Kind, Name, Vec<Ty>),
}

fn value(name: Name, arguments: impl Into<Vec<Ty>>) -> Ty {
    Rc::new(Term::Struct(Kind::Value, name, arguments.into()))
}

fn wrap(child: Ty) -> Ty {
    value(WRAP, [child])
}

fn pair(reverse: bool) -> Ty {
    let mut args = [Rc::new(Term::I32), Rc::new(Term::U32)];
    if reverse {
        args.reverse();
    }
    value(PAIR, args)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Row {
    stride: usize,
    public: bool,
}

const WORD: Row = Row {
    stride: 4,
    public: true,
};

#[derive(Debug, Eq, PartialEq)]
enum Reject {
    Duplicate,
    Category,
    Missing,
    Edge,
    Private,
    Foreign,
    Introduction,
    Stale,
}

// Rows stand for declarations with phantom arguments. No recursive field expansion.
#[derive(Clone, Debug, Default)]
struct Catalog(BTreeMap<Ty, Row>);

impl Catalog {
    fn extend(&self, additions: &[(Ty, Row)]) -> Result<Self, Reject> {
        let mut next = self.clone();
        let mut categories = BTreeMap::new();
        for (key, row) in additions {
            if next.0.insert(key.clone(), *row).is_some() {
                return Err(Reject::Duplicate);
            }
        }
        for key in next.0.keys() {
            let Term::Struct(kind, name, args) = key.as_ref() else {
                panic!("fixtures define structs only");
            };
            if *categories.entry(*name).or_insert(*kind) != *kind {
                return Err(Reject::Category);
            }
            for child in args {
                if matches!(child.as_ref(), Term::Struct(..)) && !next.0.contains_key(child) {
                    return Err(Reject::Missing);
                }
            }
        }
        Ok(next)
    }

    // Check type dependencies through every argument. Only the requested constructor
    // needs to be public in this model of a third-party caller.
    fn construct(&self, key: &Ty, edges: &[&str]) -> Result<Row, Reject> {
        let row = *self.0.get(key).ok_or(Reject::Missing)?;
        let mut work = vec![key];
        while let Some(ty) = work.pop() {
            if let Term::Struct(_, name, args) = ty.as_ref() {
                if !edges.contains(&name.0) {
                    return Err(Reject::Edge);
                }
                work.extend(args);
            }
        }
        if !row.public {
            return Err(Reject::Private);
        }
        Ok(row)
    }
}

#[test]
fn projected_and_exact_keys_agree_only_inside_the_checked_domain() {
    // Reference projection of Runtime's struct LayoutKey, not a second live index.
    let project = |ty: &Ty| match ty.as_ref() {
        Term::Struct(_, name, args) => (*name, args.clone()),
        _ => unreachable!(),
    };
    let leaves = [
        pair(false),
        pair(true),
        value(
            Name("other", "Pair"),
            [Rc::new(Term::I32), Rc::new(Term::U32)],
        ),
    ];
    let mut rows = Vec::new();
    for leaf in leaves {
        let mut key = leaf;
        for _ in 0..=8 {
            rows.push((key.clone(), WORD));
            key = wrap(key);
        }
    }
    let catalog = Catalog::default().extend(&rows).unwrap();
    let projected: BTreeMap<_, _> = rows.iter().map(|(key, _)| (project(key), key)).collect();
    assert_eq!(catalog.0.len(), 27);
    assert_eq!(projected.len(), 27);
    let by_stride: BTreeMap<_, _> = rows.iter().map(|(key, row)| (row.stride, key)).collect();
    assert_eq!(by_stride.len(), 1);
    assert_ne!(by_stride[&WORD.stride], &rows[0].0);
    for (key, row) in &rows {
        assert_eq!(
            catalog.0.get_key_value(key).unwrap().0,
            projected[&project(key)]
        );
        assert_eq!(row.stride, WORD.stride);
    }
    let rebuilt = wrap(pair(false));
    assert!(!Rc::ptr_eq(&rebuilt, &rows[1].0));
    assert_eq!(catalog.0.get_key_value(&rebuilt).unwrap().0, &rows[1].0);
    assert_ne!(rebuilt, wrap(pair(true)));

    let impostor = Rc::new(Term::Struct(Kind::Object, WRAP, vec![pair(false)]));
    assert_eq!(projected[&project(&impostor)], &rebuilt);
    assert!(!catalog.0.contains_key(&impostor));
    // Exact keys alone would also admit two categories under disjoint arguments.
    let disjoint = Rc::new(Term::Struct(Kind::Object, WRAP, vec![Rc::new(Term::I32)]));
    assert!(!catalog.0.contains_key(&disjoint));
    assert_eq!(
        catalog.extend(&[(disjoint, WORD)]).unwrap_err(),
        Reject::Category
    );
}

#[test]
fn a_hit_is_neither_a_dependency_edge_nor_permission() {
    let outer = wrap(pair(false));
    let hidden = Row {
        public: false,
        ..WORD
    };
    let graph = Catalog::default()
        .extend(&[(outer.clone(), WORD), (pair(false), hidden)])
        .unwrap();
    let both = ["app", "data"];
    assert_eq!(graph.construct(&outer, &both), Ok(WORD));
    assert_eq!(graph.construct(&outer, &["app"]), Err(Reject::Edge));
    assert_eq!(graph.construct(&pair(false), &both), Err(Reject::Private));
    assert_eq!(
        graph.construct(&wrap(pair(true)), &both),
        Err(Reject::Missing)
    );
    // The outer row is unchanged, but a different graph has only the namesake child.
    assert_eq!(
        Catalog::default()
            .extend(&[(outer, WORD), (pair(true), hidden)])
            .unwrap_err(),
        Reject::Missing
    );
}

#[test]
fn the_same_application_can_have_different_contracts_in_independent_graphs() {
    let key = wrap(pair(false));
    let original = Catalog::default()
        .extend(&[(pair(false), WORD), (key.clone(), WORD)])
        .unwrap();
    let wider = Row { stride: 8, ..WORD };
    let replacement = [(wrap(pair(false)), wider)];
    let independent = Catalog::default()
        .extend(&[(pair(false), WORD)])
        .unwrap()
        .extend(&replacement)
        .unwrap();
    assert_eq!(independent.0[&key], wider);
    assert_eq!(
        original.extend(&replacement).unwrap_err(),
        Reject::Duplicate
    );
    assert_eq!(original.0[&key], WORD);
}

#[derive(Clone)]
struct Slot {
    argument: Ty, // read<T>, with one fixed signature and owner
    introduced: Rc<()>,
    body: Rc<i32>,
}

struct Binding {
    lineage: u32,
    index: usize,
    introduced: Rc<()>,
}

struct Selection {
    body: Rc<i32>,
    descriptors: Rc<Catalog>,
}

struct Image {
    lineage: u32,
    epoch: u32,
    types: Rc<Catalog>,
    slots: Vec<Slot>,
}

struct Draft {
    base: Rc<Image>,
    next: Rc<Image>,
}

impl Image {
    fn initial(lineage: u32) -> Rc<Self> {
        let types = Catalog::default()
            .extend(&[(pair(false), WORD), (wrap(pair(false)), WORD)])
            .unwrap();
        Rc::new(Self {
            lineage,
            epoch: 1,
            types: Rc::new(types),
            slots: vec![Slot {
                argument: wrap(pair(false)),
                introduced: Rc::new(()),
                body: Rc::new(10),
            }],
        })
    }

    fn prepare(
        self: &Rc<Self>,
        additions: &[(Ty, Row)],
        argument: Ty,
        result: i32,
    ) -> Result<Draft, Reject> {
        let types = self.types.extend(additions)?;
        if !types.0.contains_key(&argument) {
            return Err(Reject::Missing);
        }
        let mut slots = self.slots.clone();
        let body = Rc::new(result);
        if let Some(slot) = slots.iter_mut().find(|slot| slot.argument == argument) {
            slot.body = body;
        } else {
            slots.push(Slot {
                argument,
                introduced: Rc::new(()),
                body,
            });
        }
        let next = Rc::new(Self {
            lineage: self.lineage,
            epoch: self.epoch + 1,
            types: Rc::new(types),
            slots,
        });
        Ok(Draft {
            base: self.clone(),
            next,
        })
    }

    fn bind(&self, argument: &Ty) -> Result<Binding, Reject> {
        let index = self
            .slots
            .iter()
            .position(|slot| &slot.argument == argument)
            .ok_or(Reject::Missing)?;
        Ok(Binding {
            lineage: self.lineage,
            index,
            introduced: self.slots[index].introduced.clone(),
        })
    }

    fn resolve(&self, binding: &Binding) -> Result<&Rc<i32>, Reject> {
        if self.lineage != binding.lineage {
            return Err(Reject::Foreign);
        }
        let slot = self.slots.get(binding.index).ok_or(Reject::Missing)?;
        if !Rc::ptr_eq(&slot.introduced, &binding.introduced) {
            return Err(Reject::Introduction);
        }
        Ok(&slot.body)
    }

    fn capture(&self, binding: &Binding) -> Result<Selection, Reject> {
        Ok(Selection {
            body: self.resolve(binding)?.clone(),
            descriptors: self.types.clone(),
        })
    }
}

fn publish(current: &mut Rc<Image>, draft: Draft) -> Result<(), Reject> {
    if !Rc::ptr_eq(current, &draft.base) {
        return Err(Reject::Stale);
    }
    *current = draft.next;
    Ok(())
}

#[test]
fn identical_keys_epochs_and_slot_numbers_do_not_authorize_a_sibling() {
    let mut current = Image::initial(1);
    let old = current.bind(&wrap(pair(false))).unwrap();
    assert_eq!(Image::initial(2).resolve(&old), Err(Reject::Foreign));
    assert!(matches!(
        current.prepare(&[(pair(false), WORD)], pair(false), 11),
        Err(Reject::Duplicate)
    ));
    assert!(matches!(current.bind(&pair(false)), Err(Reject::Missing)));
    let key = wrap(pair(true));
    let rows = [(key.clone(), WORD), (pair(true), WORD)];
    let winner = current.prepare(&rows, key.clone(), 20).unwrap();
    let loser = current.prepare(&rows, key.clone(), 99).unwrap();
    let rejected = loser.next.bind(&key).unwrap();
    assert_eq!(winner.next.epoch, loser.next.epoch);
    assert_eq!(current.resolve(&rejected), Err(Reject::Missing));
    publish(&mut current, winner).unwrap();
    assert_eq!(publish(&mut current, loser), Err(Reject::Stale));
    let accepted = current.bind(&key).unwrap();
    assert_eq!(accepted.index, rejected.index);
    assert_eq!(current.resolve(&rejected), Err(Reject::Introduction));
    assert_eq!(**current.resolve(&accepted).unwrap(), 20);
    assert_eq!(**current.resolve(&old).unwrap(), 10);
}

#[test]
fn selection_holds_code_and_types_but_named_calls_follow_adoption() {
    let mut current = Image::initial(1);
    let key = wrap(pair(false));
    let named = current.bind(&key).unwrap();
    let fixed = current.clone();
    let added = wrap(pair(true));
    let v2 = current
        .prepare(
            &[(pair(true), WORD), (added.clone(), WORD)],
            added.clone(),
            20,
        )
        .unwrap();
    publish(&mut current, v2).unwrap();
    assert!(!fixed.types.0.contains_key(&added));
    let selected = current.capture(&named).unwrap();
    assert!(Rc::ptr_eq(&selected.body, fixed.resolve(&named).unwrap()));
    let retired = Rc::downgrade(&selected.body);
    let turn = current.clone();
    let v3_only = wrap(added.clone());
    let v3 = current
        .prepare(&[(v3_only.clone(), WORD)], key, 30)
        .unwrap();
    publish(&mut current, v3).unwrap();
    assert_eq!(**turn.resolve(&named).unwrap(), 10);
    assert_eq!(**fixed.resolve(&named).unwrap(), 10);
    drop(turn);
    drop(fixed);
    assert_eq!(
        (*selected.body, **current.resolve(&named).unwrap()),
        (10, 30)
    );
    assert_eq!(selected.descriptors.0.get(&added), Some(&WORD));
    assert_eq!(selected.descriptors.0.get(&v3_only), None);
    assert_eq!(current.types.0.get(&v3_only), Some(&WORD));
    assert!(retired.upgrade().is_some());
    let descriptors = selected.descriptors.clone();
    drop(selected);
    assert!(retired.upgrade().is_none());
    assert_eq!(descriptors.0.get(&added), Some(&WORD));
    assert_eq!(**current.resolve(&named).unwrap(), 30);
}
