//! Proposal 02: can a cross-trait lookup retain a useful module dependency?
//! rustc --edition 2024 --test -D warnings benchmarks/tools/semantic_reads.rs -o target/semantic_reads_tests.exe
//! One unchanged consumer per query. The supplier is always checked separately.
//! Two traits offer `read`; an exact H<T> impl can require T: Mark. Mark can
//! also be queried alone. A headless header is an unconditional blanket.
//! Catalogs are coherent inputs; H declares no bounds on its own parameter.
//! This tests invalidation, not Kagari's type checker or source edit classifier.

use std::collections::{BTreeMap, BTreeSet};

type Head = u16;
type Id = u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Trait {
    Read,
    Other,
    Mark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    owner: Trait,
    head: Option<Head>,
    conditional: bool,
    target: Id,
}

fn row(owner: Trait, head: Head) -> Header {
    Header {
        owner,
        head: Some(head),
        conditional: false,
        target: 42,
    }
}

type Catalog = BTreeMap<Id, Header>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Query {
    Method {
        head: Head,
        item: Option<Head>, // None: use H's rigid parameter for discovery.
        other_in_scope: bool,
    },
    Mark(Head),
}

fn query(head: Head) -> Query {
    Query::Method {
        head,
        item: Some(9),
        other_in_scope: true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Bound(bool),
    Missing,
    Selected { implementation: Id, target: Id },
    Ambiguous,
    Recovery { template: Option<Id> },
}

// Independent cold oracle: inspect raw declarations, including the entire
// prerequisite relation. No bucket, change set, trace or incremental reducer.
fn cold(rows: &Catalog, q: Query) -> Answer {
    let marked = |item| {
        rows.values()
            .any(|r| r.owner == Trait::Mark && (r.head.is_none() || r.head == item))
    };
    let (head, item, other_in_scope) = match q {
        Query::Mark(item) => return Answer::Bound(marked(Some(item))),
        Query::Method {
            head,
            item,
            other_in_scope,
        } => (head, item, other_in_scope),
    };
    let mut applicable = Vec::new();
    let mut pending = false;
    for (&id, h) in rows {
        if h.owner == Trait::Mark || (!other_in_scope && h.owner == Trait::Other) {
            continue;
        }
        if h.head.is_some() && h.head != Some(head) {
            continue;
        }
        if h.conditional && !marked(item) {
            pending |= item.is_none();
            continue;
        }
        applicable.push((id, h.target));
    }
    if item.is_none() {
        return Answer::Recovery {
            template: match applicable.as_slice() {
                [(id, _)] if !pending => Some(*id),
                _ => None,
            },
        };
    }
    match applicable.as_slice() {
        [] => Answer::Missing,
        &[(implementation, target)] => Answer::Selected {
            implementation,
            target,
        },
        _ => Answer::Ambiguous,
    }
}

#[derive(Default, Debug)]
struct Changes {
    any_trait: BTreeSet<Option<Head>>,
    named: BTreeSet<(Trait, Option<Head>)>,
}

impl Changes {
    fn between(before: &Catalog, after: &Catalog) -> Self {
        let mut changes = Self::default();
        for (left, right) in [(before, after), (after, before)] {
            for (id, h) in left {
                if right.get(id) != Some(h) {
                    changes.any_trait.insert(h.head);
                    changes.named.insert((h.owner, h.head));
                }
            }
        }
        changes
    }
}

#[derive(Default, Debug)]
struct Reads {
    any_trait: BTreeSet<Head>,
    named: BTreeSet<(Trait, Head)>,
}

impl Reads {
    fn affected(&self, delta: &Changes) -> bool {
        self.any_trait
            .iter()
            .any(|head| delta.any_trait.contains(&None) || delta.any_trait.contains(&Some(*head)))
            || self.named.iter().any(|&(owner, head)| {
                delta.named.contains(&(owner, None)) || delta.named.contains(&(owner, Some(head)))
            })
    }
}

struct Entry {
    query: Query,
    answer: Answer,
    reads: Option<Reads>,
}

struct Index(BTreeMap<Option<Head>, Vec<(Id, Header)>>);

impl Index {
    fn build(rows: &Catalog) -> Self {
        let mut index = Self(BTreeMap::new());
        for (&id, &header) in rows {
            index.0.entry(header.head).or_default().push((id, header));
        }
        index
    }

    fn candidates(&self, head: Option<Head>) -> impl Iterator<Item = &(Id, Header)> {
        head.into_iter()
            .map(Some)
            .chain([None])
            .filter_map(|key| self.0.get(&key))
            .flatten()
    }

    fn proves_mark(&self, item: Option<Head>, reads: &mut Reads) -> bool {
        if let Some(head) = item {
            reads.named.insert((Trait::Mark, head));
        }
        // A rigid parameter can match the blanket, never an exact item.
        self.candidates(item).any(|(_, h)| h.owner == Trait::Mark)
    }

    fn check(&self, query: Query) -> Entry {
        let mut reads = Reads::default();
        let (head, item, other_in_scope) = match query {
            Query::Mark(item) => {
                return Entry {
                    query,
                    answer: Answer::Bound(self.proves_mark(Some(item), &mut reads)),
                    reads: Some(reads),
                };
            }
            Query::Method {
                head,
                item,
                other_in_scope,
            } => (head, item, other_in_scope),
        };
        reads.any_trait.insert(head);
        let mut answer = Answer::Missing;
        let mut deferred = false;
        for &(implementation, header) in self.candidates(Some(head)) {
            match header.owner {
                Trait::Mark => continue,
                Trait::Other if !other_in_scope => continue,
                _ => {}
            }
            if header.conditional && !self.proves_mark(item, &mut reads) {
                deferred |= item.is_none();
                continue;
            }
            answer = match answer {
                Answer::Missing => Answer::Selected {
                    implementation,
                    target: header.target,
                },
                _ => Answer::Ambiguous,
            };
        }
        if item.is_none() {
            let template = match answer {
                Answer::Selected { implementation, .. } if !deferred => Some(implementation),
                _ => None,
            };
            answer = Answer::Recovery { template };
        }
        Entry {
            query,
            answer,
            reads: item.map(|_| reads),
        }
    }
}

impl Entry {
    fn update(&mut self, query: Query, delta: &Changes, next: &Index) -> bool {
        if query == self.query && self.reads.as_ref().is_some_and(|r| !r.affected(delta)) {
            return false;
        }
        *self = next.check(query);
        true
    }
}

const CONDITIONAL: Header = Header {
    owner: Trait::Read,
    head: Some(1),
    conditional: true,
    target: 7,
};

const BLANKET: Header = Header {
    owner: Trait::Other,
    head: None,
    conditional: false,
    target: 8,
};

const UNIVERSAL_MARK: Header = Header {
    owner: Trait::Mark,
    head: None,
    conditional: false,
    target: 42,
};

#[test]
fn recovered_bound_needs_a_proof_for_the_rigid_item() {
    let q = Query::Method {
        head: 1,
        item: None,
        other_in_scope: true,
    };
    for (marker, template) in [(UNIVERSAL_MARK, Some(1)), (row(Trait::Mark, 9), None)] {
        let rows = Catalog::from([(1, CONDITIONAL), (3, marker)]);
        let expected = Answer::Recovery { template };
        let entry = Index::build(&rows).check(q);
        assert_eq!(entry.answer, expected);
        assert_eq!(cold(&rows, q), expected);
        assert!(entry.reads.is_none());
    }
}

#[test]
fn every_small_catalog_pair_matches_a_cold_scan() {
    let mut worlds = Vec::new();
    for read in [
        None,
        Some(row(Trait::Read, 1)),
        Some(row(Trait::Read, 2)),
        Some(CONDITIONAL),
    ] {
        for other in [None, Some(row(Trait::Other, 2)), Some(BLANKET)] {
            for mark in [
                None,
                Some(row(Trait::Mark, 9)),
                Some(row(Trait::Mark, 10)),
                Some(UNIVERSAL_MARK),
            ] {
                let rows: Catalog = [read, other, mark]
                    .into_iter()
                    .zip([1, 2, 3])
                    .filter_map(|(h, id)| Some((id, h?)))
                    .collect();
                worlds.push((Index::build(&rows), rows));
            }
        }
    }
    assert_eq!(worlds.len(), 48);
    let mut queries = vec![Query::Mark(9), Query::Mark(10)];
    for head in [1, 2, 3] {
        for item in [None, Some(9), Some(10)] {
            for other_in_scope in [false, true] {
                queries.push(Query::Method {
                    head,
                    item,
                    other_in_scope,
                });
            }
        }
    }
    let mut comparisons = 0;
    for (old, before) in &worlds {
        for (new, after) in &worlds {
            let changes = Changes::between(before, after);
            for &q in &queries {
                let mut entry = old.check(q);
                assert_eq!(entry.answer, cold(before, q));
                entry.update(q, &changes, new);
                assert_eq!(
                    entry.answer,
                    cold(after, q),
                    "{before:?} -> {after:?}, {q:?}"
                );
                comparisons += 1;
            }
        }
    }
    assert_eq!(comparisons, 46_080);
}

#[test]
fn negative_named_bound_needs_its_own_blanket_dependency() {
    let before = Catalog::new();
    let after = Catalog::from([(3, UNIVERSAL_MARK)]);
    let old = Index::build(&before);
    let next = Index::build(&after);
    let q = Query::Mark(9);
    let mut delta = Changes::between(&before, &after);
    let mut entry = old.check(q);
    assert_eq!(entry.answer, Answer::Bound(false));
    let reads = entry.reads.as_ref().unwrap();
    assert!(reads.any_trait.is_empty());
    assert_eq!(reads.named, BTreeSet::from([(Trait::Mark, 9)]));
    assert!(entry.update(q, &delta, &next));
    assert_eq!(entry.answer, Answer::Bound(true));
    assert_eq!(entry.answer, cold(&after, q));

    // For this sole named read, suppress only the (owner, None) check.
    // Leave the cross-trait wildcard event intact: it must not rescue this miss.
    let mut mutant = old.check(q);
    assert!(delta.named.remove(&(Trait::Mark, None)));
    assert!(delta.any_trait.contains(&None));
    assert!(!mutant.update(q, &delta, &next));
    assert_eq!(mutant.answer, Answer::Bound(false));
    assert_ne!(mutant.answer, entry.answer);
}

#[test]
fn equal_miss_must_replace_its_dependencies() {
    let empty = Catalog::new();
    let conditional = Catalog::from([(1, CONDITIONAL)]);
    let satisfied = Catalog::from([(1, CONDITIONAL), (2, row(Trait::Mark, 9))]);
    let q = query(1);
    let mut entry = Index::build(&empty).check(q);
    let mut retained = Index::build(&empty).check(q);
    assert_eq!(entry.answer, Answer::Missing);
    assert!(entry.update(
        q,
        &Changes::between(&empty, &conditional),
        &Index::build(&conditional)
    ));
    assert_eq!(entry.answer, Answer::Missing);
    let change = Changes::between(&conditional, &satisfied);
    let next = Index::build(&satisfied);
    // Retaining the old trace on equal output misses the newly read Mark bucket.
    assert!(!retained.update(q, &change, &next));
    assert_eq!(retained.answer, Answer::Missing);
    assert!(entry.update(q, &change, &next));
    assert_eq!(entry.answer, cold(&satisfied, q));
    assert_eq!(
        entry.answer,
        Answer::Selected {
            implementation: 1,
            target: 7
        }
    );
}

#[test]
fn recovery_and_scope_are_not_supplier_edits() {
    let rows = Catalog::from([(1, CONDITIONAL), (2, BLANKET), (3, row(Trait::Mark, 9))]);
    let index = Index::build(&rows);
    let delta = Changes::default();
    let mut entry = index.check(query(1));
    assert_eq!(entry.answer, Answer::Ambiguous);
    let partial = |head| Query::Method {
        head,
        item: None,
        other_in_scope: true,
    };
    let q = partial(1);
    assert!(entry.update(q, &delta, &index));
    assert_eq!(entry.answer, Answer::Recovery { template: None });
    assert!(entry.reads.is_none());
    assert!(entry.update(q, &delta, &index));
    assert!(entry.update(partial(2), &delta, &index));
    assert_eq!(entry.answer, Answer::Recovery { template: Some(2) });
    assert!(entry.update(query(2), &delta, &index));
    assert_eq!(
        entry.answer,
        Answer::Selected {
            implementation: 2,
            target: 8
        }
    );
    let hidden = Query::Method {
        head: 2,
        item: Some(9),
        other_in_scope: false,
    };
    assert!(entry.update(hidden, &delta, &index));
    assert_eq!(entry.answer, Answer::Missing);
}

// Mutate only the invalidation rule. Each broken rule must actually reuse a
// stale answer, not merely invalidate fewer entries than the proposed rule.
fn stale(before: Catalog, after: Catalog, break_rule: impl FnOnce(&mut Reads, &mut Changes)) {
    let q = query(1);
    let mut delta = Changes::between(&before, &after);
    let mut entry = Index::build(&before).check(q);
    let next = Index::build(&after);
    let expected = cold(&after, q);
    assert_eq!(entry.answer, cold(&before, q));
    assert_eq!(next.check(q).answer, expected);
    let reads = entry.reads.as_mut().unwrap();
    assert!(reads.affected(&delta));
    break_rule(reads, &mut delta);
    assert!(!entry.update(q, &delta, &next));
    assert_ne!(entry.answer, expected);
}

#[test]
fn unsound_shortcuts_have_counterexamples() {
    let read = row(Trait::Read, 1);
    let initial = Catalog::from([(1, read)]);
    stale(Catalog::new(), initial.clone(), |reads, _| {
        reads.any_trait.clear()
    });
    stale(
        initial.clone(),
        Catalog::from([(1, read), (2, row(Trait::Other, 1))]),
        |reads, _| {
            reads.any_trait.clear();
            reads.named.insert((Trait::Read, 1)); // Track just the previous winner.
        },
    );
    stale(
        initial.clone(),
        Catalog::from([(1, read), (2, BLANKET)]),
        |_, d| {
            d.any_trait.remove(&None);
        },
    );
    stale(
        initial.clone(),
        Catalog::from([(1, row(Trait::Read, 2))]),
        |_, d| {
            d.any_trait.remove(&Some(1)); // Notify only the new head.
        },
    );
    stale(
        initial,
        Catalog::from([(1, Header { target: 99, ..read })]),
        |_, d| {
            *d = Changes::default(); // Compare membership but ignore the contract.
        },
    );
    stale(
        Catalog::from([(1, CONDITIONAL)]),
        Catalog::from([(1, CONDITIONAL), (2, row(Trait::Mark, 9))]),
        |reads, _| reads.named.clear(),
    );
}

#[test]
fn invalidation_fanout_depends_on_receiver_diversity_and_blankets() {
    let empty = Catalog::new();
    let exact = Catalog::from([(1, row(Trait::Read, 1))]);
    let both = Catalog::from([(1, row(Trait::Read, 1)), (2, BLANKET)]);
    for distinct in [true, false] {
        let first = Index::build(&empty);
        let mut entries: Vec<_> = (1..=4096)
            .map(|i| first.check(query(if distinct { i } else { 1 })))
            .collect();
        for (before, after, count) in [
            (&empty, &exact, if distinct { 1 } else { 4096 }),
            (&exact, &both, 4096),
        ] {
            let changes = Changes::between(before, after);
            let next = Index::build(after);
            let mut checks = 0;
            let mut broad_checks = 0;
            for entry in &mut entries {
                let mut broad = Entry {
                    query: entry.query,
                    answer: entry.answer,
                    reads: None,
                };
                broad_checks += usize::from(broad.update(entry.query, &changes, &next));
                checks += usize::from(entry.update(entry.query, &changes, &next));
                assert_eq!(entry.answer, cold(after, entry.query));
                assert_eq!(broad.answer, entry.answer);
            }
            assert_eq!(broad_checks, 4096);
            assert_eq!(checks, count);
        }
    }
}
