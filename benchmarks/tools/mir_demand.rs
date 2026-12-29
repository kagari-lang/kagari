//! Standalone model: rustc --edition 2024 --test -D warnings benchmarks/tools/mir_demand.rs -o target/mir_demand_tests.exe
//! One generic application per key, foreign calls only. Simulate whole-owner
//! completion orders, not threads, local lowering, real types or machine time.

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet, HashSet},
    iter, mem,
    rc::Rc,
};

// The placement also identifies the implementation in this small universe.
// Distinct implementations can inherit the same authored default.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
struct Key(usize, usize, usize); // owner, authored declaration, argument

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Demand(Key, usize); // target, authored call site

#[derive(Default)]
struct Graph {
    roots: Vec<Demand>,
    calls: BTreeMap<Key, Vec<Demand>>,
    unchanged: BTreeSet<Key>,
}

#[derive(Debug, Eq, PartialEq)]
enum Error {
    Expansion(Demand),
    Cancelled,
}

// Independent reference: stable-sort an undeduplicated frontier, then walk
// literal call paths to identify the first occurrence of this declaration.
fn oracle(graph: &Graph, limit: usize) -> Result<Vec<Demand>, Error> {
    let mut pending: Vec<_> = graph
        .roots
        .iter()
        .map(|&d| (d, Vec::<Key>::new()))
        .collect();
    let mut seen = graph.unchanged.clone();
    let mut counts = BTreeMap::new();
    let mut listing = Vec::new();
    while !pending.is_empty() {
        let mut round = mem::take(&mut pending);
        round.sort_by_key(|(Demand(Key(owner, ..), _), _)| *owner);
        for (demand, mut path) in round {
            let Demand(key, _) = demand;
            if !seen.insert(key) {
                continue;
            }
            let first = path.iter().find(|p| p.1 == key.1).copied().unwrap_or(key);
            let count = counts.entry(first).or_insert(0usize);
            *count += 1;
            if *count > limit {
                return Err(Error::Expansion(demand));
            }
            listing.push(demand);
            path.push(key);
            if let Some(calls) = graph.calls.get(&key) {
                pending.extend(calls.iter().map(|&call| (call, path.clone())));
            }
        }
    }
    Ok(listing)
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Fault {
    #[default]
    None,
    NoFence,
    FirstFamilyOnly,
    NewestOnly,
    CompletionOrder,
    FirstWorkerError,
    ChargeDuplicates,
    PublishPrefix,
}

#[derive(Default)]
struct Run {
    // Position in this permutation ranks owner completion inside a window.
    order: Vec<usize>,
    jobs: usize,
    fault: Fault,
    cancel_at: Option<usize>,
    polls: usize,
    widths: Vec<usize>,
}

impl Run {
    fn poll(&mut self) -> Result<(), Error> {
        self.polls += 1;
        if self.cancel_at == Some(self.polls) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Ancestry {
    family: Option<Key>,
    counters: BTreeMap<usize, Rc<Cell<usize>>>,
}

struct Owner {
    index: usize,
    requests: Vec<(Demand, Ancestry)>,
}

impl Owner {
    fn lower(mut self, limit: usize, run: &mut Run) -> Result<Self, Error> {
        for (demand, path) in &mut self.requests {
            run.poll()?;
            let Demand(key, _) = *demand;
            let count = path.counters.entry(key.1).or_default();
            if count.get() == limit {
                return Err(Error::Expansion(*demand));
            }
            count.set(count.get() + 1);
            if path.family.is_none() || run.fault == Fault::NewestOnly {
                path.family = Some(key);
            }
        }
        Ok(self)
    }
}

#[derive(Default)]
struct Queue {
    known: HashSet<Key>,
    ready: BTreeMap<usize, Owner>,
}

impl Queue {
    fn enqueue(&mut self, demand: Demand, path: &Ancestry, run: &mut Run) -> Result<(), Error> {
        run.poll()?;
        let Demand(key @ Key(index, ..), _) = demand;
        if self.known.insert(key) || run.fault == Fault::ChargeDuplicates {
            self.ready
                .entry(index)
                .or_insert_with(|| Owner {
                    index,
                    requests: Vec::new(),
                })
                .requests
                .push((demand, path.clone()));
        }
        Ok(())
    }
}

// Stop at the first overlap, even if a later owner could run. Repeated
// families *within* one owner are safe: its local stream stays ordered.
fn window(ready: &mut BTreeMap<usize, Owner>, run: &mut Run) -> Result<Vec<Owner>, Error> {
    let mut claimed = HashSet::new();
    let mut batch = Vec::new();
    'owners: while batch.len() < run.jobs {
        let Some(entry) = ready.first_entry() else {
            break;
        };
        let families = entry
            .get()
            .requests
            .iter()
            .filter_map(|(_, path)| path.family);
        let mut local = HashSet::new();
        for key in families {
            run.poll()?;
            if claimed.contains(&key) && run.fault != Fault::NoFence {
                break 'owners;
            }
            local.insert(key);
            if run.fault == Fault::FirstFamilyOnly {
                break;
            }
        }
        claimed.extend(local);
        batch.push(entry.remove());
    }
    run.widths.push(batch.len());
    batch.sort_by_key(|owner| run.order.iter().position(|&i| i == owner.index));
    Ok(batch)
}

// Only the final swap is externally visible. Paths, even shared counters,
// belong to this invocation; abort drops the entire draft, not just its tail.
fn compile(
    graph: &Graph,
    limit: usize,
    run: &mut Run,
    published: &mut Vec<Demand>,
) -> Result<(), Error> {
    assert!(run.jobs > 0);
    let mut queue = Queue::default();
    queue.known.extend(&graph.unchanged);
    for &root in &graph.roots {
        queue.enqueue(root, &Ancestry::default(), run)?;
    }
    let mut draft = Vec::new();
    while !queue.ready.is_empty() {
        let mut ready = mem::take(&mut queue.ready);
        let mut products = Vec::new();
        while !ready.is_empty() {
            let mut results = Vec::new();
            for owner in window(&mut ready, run)? {
                let index = owner.index;
                let result = owner.lower(limit, run);
                if run.fault == Fault::FirstWorkerError
                    && let Err(error) = result
                {
                    return Err(error);
                }
                if matches!(result, Err(Error::Cancelled)) {
                    return Err(Error::Cancelled);
                }
                results.push((index, result));
            }
            if run.fault != Fault::CompletionOrder {
                results.sort_by_key(|(index, _)| *index);
            }
            for (_, result) in results {
                run.poll()?;
                products.push(result?);
            }
        }
        for owner in products {
            for (demand, path) in owner.requests {
                run.poll()?;
                draft.push(demand);
                if run.fault == Fault::PublishPrefix {
                    published.push(demand);
                }
                if let Some(calls) = graph.calls.get(&demand.0) {
                    for &call in calls {
                        queue.enqueue(call, &path, run)?;
                    }
                }
            }
        }
    }
    run.poll()?;
    *published = draft;
    Ok(())
}

fn reverse(jobs: usize, fault: Fault) -> Run {
    Run {
        jobs,
        fault,
        order: (0..8).rev().collect(),
        ..Run::default()
    }
}

fn outcome(graph: &Graph, limit: usize, run: &mut Run) -> Result<Vec<Demand>, Error> {
    let mut listing = Vec::new();
    compile(graph, limit, run, &mut listing)?;
    Ok(listing)
}

fn fork(split: usize, total: usize) -> Graph {
    let root = Key(0, 0, 0);
    let left = Key(1, 1, 0);
    let right = Key(2, 2, 0);
    let mut graph = Graph::default();
    graph.roots.push(Demand(root, 0));
    graph
        .calls
        .insert(root, vec![Demand(right, 2), Demand(left, 1)]);
    for i in 1..total {
        let (parent, owner) = if i <= split { (left, 3) } else { (right, 4) };
        let calls = graph.calls.entry(parent).or_default();
        calls.push(Demand(Key(owner, 0, i), 100 + i));
        if i == 1 {
            calls.push(Demand(Key(owner, 0, i), 99));
        }
    }
    graph
}

#[test]
fn inherited_default_uses_the_authored_limit_and_exact_first_site() {
    for split in [17, 1006] {
        for total in [1024, 1025] {
            let graph = fork(split, total);
            let expected = oracle(&graph, 1024);
            if total == 1024 {
                assert_eq!(expected.as_ref().unwrap().len(), 1026); // plus two helpers
                assert_eq!(
                    outcome(&graph, 1024, &mut reverse(4, Fault::ChargeDuplicates)),
                    Err(Error::Expansion(Demand(Key(4, 0, 1023), 1123)))
                );
            } else {
                assert_eq!(
                    expected,
                    Err(Error::Expansion(Demand(Key(4, 0, 1024), 1124)))
                );
                // Reverse completion spends the shared allowance on the wrong branch.
                for fault in [Fault::NoFence, Fault::NewestOnly] {
                    assert_eq!(
                        outcome(&graph, 1024, &mut reverse(4, fault)),
                        Err(Error::Expansion(Demand(Key(3, 0, split), 100 + split)))
                    );
                }
            }
            for jobs in [1, 2, 4] {
                assert_eq!(
                    outcome(&graph, 1024, &mut reverse(jobs, Fault::None)),
                    expected
                );
            }
        }
    }
}

fn diamond() -> Graph {
    let mut graph = Graph::default();
    let shared = Key(4, 0, 5);
    let installed = Key(5, 0, 6);
    graph.unchanged.insert(installed);
    for i in (0..4).rev() {
        let key = Key(i, 0, i);
        graph.roots.push(Demand(key, i));
        graph
            .calls
            .insert(key, vec![Demand(shared, 10 + i), Demand(installed, 20 + i)]);
    }
    graph.calls.insert(shared, vec![Demand(Key(0, 0, 0), 30)]);
    graph
}

#[test]
fn every_four_owner_permutation_keeps_first_origin_and_stops_at_installed_or_cycle() {
    let graph = diamond();
    let expected = oracle(&graph, 2).unwrap();
    assert_eq!(expected.len(), 5);
    assert_eq!(expected[4], Demand(Key(4, 0, 5), 10));
    for rank in 0..24 {
        let mut order = vec![0];
        let mut n = rank;
        for owner in 1..4 {
            order.insert(n % (owner + 1), owner);
            n /= owner + 1;
        }
        for jobs in 1..=4 {
            let mut run = Run {
                jobs,
                order: order.clone(),
                ..Run::default()
            };
            assert_eq!(outcome(&graph, 2, &mut run).unwrap(), expected);
        }
    }
    let wrong = outcome(&graph, 2, &mut reverse(4, Fault::CompletionOrder)).unwrap();
    assert_eq!(wrong[4], Demand(Key(4, 0, 5), 13));
}

#[test]
fn disjoint_families_of_one_declaration_can_run_together_and_fail_in_order() {
    let mut graph = Graph::default();
    for i in 0..50_000 {
        let root = Key(0, 0, i);
        graph.roots.push(Demand(root, i));
        graph
            .calls
            .insert(root, vec![Demand(Key(1 + i % 4, 0, i), i + 50_000)]);
    }
    let mut run = reverse(4, Fault::None);
    let listing = outcome(&graph, 2, &mut run).unwrap();
    assert_eq!(listing.len(), 100_000);
    assert_eq!(listing, oracle(&graph, 2).unwrap());
    assert_eq!(run.widths, [1, 4]);
    let expected = Err(Error::Expansion(Demand(Key(1, 0, 0), 50_000)));
    assert_eq!(oracle(&graph, 1), expected);
    assert_eq!(outcome(&graph, 1, &mut reverse(4, Fault::None)), expected);
    assert_eq!(
        outcome(&graph, 1, &mut reverse(4, Fault::FirstWorkerError)),
        Err(Error::Expansion(Demand(Key(4, 0, 3), 50_003)))
    );
}

#[test]
fn fence_includes_every_family_but_allows_repeats_inside_one_owner() {
    let a = Key(0, 0, 0);
    let b = Key(0, 0, 1);
    let graph = Graph {
        roots: vec![Demand(a, 0), Demand(b, 1)],
        calls: BTreeMap::from([
            (a, vec![Demand(Key(1, 0, 0), 10)]),
            (
                b,
                vec![
                    Demand(Key(1, 0, 1), 11),
                    Demand(Key(1, 0, 2), 12),
                    Demand(Key(2, 0, 3), 13),
                ],
            ),
        ]),
        ..Graph::default()
    };
    let expected = Err(Error::Expansion(Demand(Key(2, 0, 3), 13)));
    let mut run = reverse(4, Fault::None);
    assert_eq!(oracle(&graph, 3), expected);
    assert_eq!(outcome(&graph, 3, &mut run), expected);
    assert_eq!(run.widths, [1, 1, 1]);
    assert_eq!(
        outcome(&graph, 3, &mut reverse(4, Fault::FirstFamilyOnly)),
        Err(Error::Expansion(Demand(Key(1, 0, 2), 12)))
    );
}

#[test]
fn cancellation_discards_shared_charges_and_partial_listing_before_retry() {
    let graph = fork(2, 6);
    let expected = oracle(&graph, 6).unwrap();
    let mut baseline = reverse(4, Fault::None);
    assert_eq!(outcome(&graph, 6, &mut baseline).unwrap(), expected);
    let previous = vec![Demand(Key(9, 9, 9), 99)];
    for at in 1..=baseline.polls {
        let mut output = previous.clone();
        let mut run = reverse(4, Fault::None);
        run.cancel_at = Some(at);
        assert_eq!(
            compile(&graph, 6, &mut run, &mut output),
            Err(Error::Cancelled)
        );
        assert_eq!(output, previous);
        compile(&graph, 6, &mut reverse(4, Fault::None), &mut output).unwrap();
        assert_eq!(output, expected);
    }
    let mut failed = previous.clone();
    assert_eq!(
        compile(&graph, 5, &mut reverse(4, Fault::None), &mut failed),
        Err(Error::Expansion(Demand(Key(4, 0, 5), 105)))
    );
    assert_eq!(failed, previous);
    let mut broken = reverse(4, Fault::PublishPrefix);
    broken.cancel_at = Some(baseline.polls);
    let mut output = previous.clone();
    assert_eq!(
        compile(&graph, 6, &mut broken, &mut output),
        Err(Error::Cancelled)
    );
    assert_ne!(output, previous);
    println!(
        "cancellation cuts and successful retries: {}",
        baseline.polls
    );
}

fn drain_suppliers(
    mut batch: BTreeSet<usize>,
    active: &mut BTreeSet<usize>,
    stack: &mut Vec<usize>,
    reverse: bool,
) {
    while let Some(owner) = if reverse {
        batch.pop_last()
    } else {
        batch.pop_first()
    } {
        if active.insert(owner) {
            stack.push(owner);
        }
    }
}

#[test]
fn two_new_suppliers_preserve_activation_and_lifo_order_around_a_repeat() {
    let trace = |reverse| {
        let mut active = BTreeSet::new();
        let mut stack = Vec::new();
        drain_suppliers(BTreeSet::from([5]), &mut active, &mut stack, reverse);
        assert_eq!(stack.pop(), Some(5));
        drain_suppliers(BTreeSet::from([8, 5, 2]), &mut active, &mut stack, reverse);
        let activated = stack.clone();
        let popped = iter::from_fn(|| stack.pop()).collect::<Vec<_>>();
        (activated, popped)
    };
    let (activated, popped) = trace(false);
    assert_eq!(activated, [2, 8]);
    assert_eq!(popped, [8, 2]);
    let (wrong_activation, wrong_pop) = trace(true);
    assert_ne!(wrong_activation, activated);
    assert_ne!(wrong_pop, popped);
}

#[test]
fn drain_sorted_supplier_batches_instead_of_skipping_a_growing_prefix() {
    let mut history = BTreeSet::new();
    let mut activated = BTreeSet::new();
    let mut oracle = Vec::new();
    let mut drained = Vec::new();
    let mut skipped = BTreeSet::new();
    let mut routed = BTreeSet::new();
    let (mut visits, mut delta) = (0, 0);
    for i in (0..1024).rev() {
        let old = history.len();
        let batch = BTreeSet::from([1023, i, i]);
        history.extend(batch.iter().copied());
        if history.len() != old {
            visits += history.len();
            oracle.extend(history.iter().copied().filter(|&s| activated.insert(s)));
            skipped.extend(history.iter().skip(old).copied());
        }
        delta += batch.len();
        drain_suppliers(batch, &mut routed, &mut drained, false);
        assert_eq!(drained, oracle);
    }
    assert_eq!((visits, delta, drained.len()), (524_800, 2047, 1024));
    assert_eq!(skipped, BTreeSet::from([1023]));
}
