//! Standalone Rust 2024 test model, not a Kagari compiler or a timing harness.
//! Two array parameters per block. All edges are possible, even after a read:
//! do not use a check's own success to prove it safe on the next iteration.

use std::{
    array,
    collections::{BTreeSet, VecDeque},
};

// A and B name fresh local parameters in each block. Each Fixed length names
// one external root with a permanent physical home, available throughout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Arg {
    A,
    B,
    Fixed(u64),
}

use Arg::{A, B, Fixed};

type Row = [Arg; 2];
type Pair = [u64; 2];
const ENTRY: Pair = [8, 1];
const ID: Row = [A, B];
const SWAP: Row = [B, A];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Edge {
    to: usize,
    args: Row,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Block {
    edges: Vec<Edge>,
    read: Option<(usize, u64)>,
    // Physical parameter homes at a collecting site just after the join.
    homes: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Facts {
    minimum: Option<Pair>,
    live: BTreeSet<Arg>,
    entry: BTreeSet<Arg>,
}

impl Facts {
    fn omit_check(&self, block: &Block) -> bool {
        block
            .read
            .is_some_and(|(slot, index)| self.minimum.is_some_and(|lengths| index < lengths[slot]))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Revision {
    number: u64,
    graph: Vec<Block>,
    facts: Vec<Facts>,
}

#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    Stale,
    Invalid,
    Exhausted,
    Cancelled,
    Unrooted(usize),
}

#[derive(Debug, PartialEq, Eq)]
enum Checkpoint {
    Equation,
    BeforeCommit,
}

struct Flow {
    incoming: Vec<Vec<(usize, Row)>>,
    forward: BTreeSet<usize>,
    backward: BTreeSet<usize>,
}

fn closure(seeds: &mut BTreeSet<usize>, edges: &[Vec<usize>]) {
    let mut queue = VecDeque::from_iter(seeds.iter().copied());
    while let Some(i) = queue.pop_front() {
        for &j in &edges[i] {
            if seeds.insert(j) {
                queue.push_back(j);
            }
        }
    }
}

impl Flow {
    // Deliberately scan both snapshots; no pass-supplied preservation claims.
    fn between(old: &[Block], new: &[Block]) -> Result<Self, Refusal> {
        let n = new.len();
        if n == 0 || old.len() != n {
            return Err(Refusal::Invalid);
        }
        let mut forward = BTreeSet::new();
        let mut backward = BTreeSet::new();
        let mut successors = vec![vec![]; n];
        let mut predecessors = vec![vec![]; n];
        let mut incoming = vec![vec![]; n];
        for (i, (before, after)) in old.iter().zip(new).enumerate() {
            if matches!(after.read, Some((2.., _))) {
                return Err(Refusal::Invalid);
            }
            let changed = before.edges != after.edges;
            if changed || before.read != after.read {
                backward.insert(i);
            }
            for e in before.edges.iter().chain(&after.edges) {
                if !(1..n).contains(&e.to) {
                    return Err(Refusal::Invalid);
                }
                if changed {
                    forward.insert(e.to);
                }
                successors[i].push(e.to);
                predecessors[e.to].push(i);
            }
            for e in &after.edges {
                incoming[e.to].push((i, e.args));
            }
        }
        closure(&mut forward, &successors);
        closure(&mut backward, &predecessors);
        Ok(Self {
            incoming,
            forward,
            backward,
        })
    }

    fn repair(
        &self,
        graph: &[Block],
        facts: &mut [Facts],
        mut step: impl FnMut() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        // An old loop can sustain a deleted input forever, even at a fixed point.
        for &i in &self.forward {
            facts[i].minimum = None;
        }
        for &i in &self.backward {
            facts[i].entry.clear();
            facts[i].live.clear();
        }
        loop {
            let mut changed = false;
            for &i in &self.forward {
                step()?;
                let next = self.incoming[i]
                    .iter()
                    .filter_map(|&(p, args)| {
                        let pair = facts[p].minimum?;
                        Some(args.map(|arg| match arg {
                            A => pair[0],
                            B => pair[1],
                            Fixed(n) => n,
                        }))
                    })
                    .reduce(|x, y| [x[0].min(y[0]), x[1].min(y[1])]);
                changed |= facts[i].minimum != next;
                facts[i].minimum = next;
            }
            for &i in self.backward.iter().rev() {
                step()?;
                let mut live = BTreeSet::new();
                for e in &graph[i].edges {
                    live.extend(facts[e.to].entry.iter().copied());
                    // Every retained column consumes its argument, even if unread.
                    live.extend(e.args);
                }
                if let Some((slot, _)) = graph[i].read {
                    live.insert([A, B][slot]);
                }
                facts[i].live = live.clone();
                live.remove(&A);
                live.remove(&B);
                changed |= facts[i].entry != live;
                facts[i].entry = live;
            }
            if !changed {
                return Ok(());
            }
        }
    }
}

impl Revision {
    fn commit(
        &mut self,
        base: u64,
        graph: Vec<Block>,
        mut poll: impl FnMut(Checkpoint) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        if base != self.number {
            return Err(Refusal::Stale);
        }
        let number = base.checked_add(1).ok_or(Refusal::Exhausted)?;
        let flow = Flow::between(&self.graph, &graph)?;
        let mut facts = self.facts.clone();
        flow.repair(&graph, &mut facts, || poll(Checkpoint::Equation))?;
        for (i, (block, fact)) in graph.iter().zip(&facts).enumerate() {
            if fact.minimum.is_none() {
                return Err(Refusal::Invalid);
            }
            if let Some(homes) = block.homes {
                for (slot, arg) in [A, B].iter().enumerate() {
                    if homes & (1 << slot) == 0 && fact.live.contains(arg) {
                        return Err(Refusal::Unrooted(i));
                    }
                }
            }
        }
        poll(Checkpoint::BeforeCommit)?;
        *self = Self {
            number,
            graph,
            facts,
        };
        Ok(())
    }
}

// Alternative only: would any downstream read demand this parameter if dead
// join columns could be pruned? This is not the existing recovery contract.
fn demanded(graph: &[Block], start: usize, slot: usize) -> bool {
    let mut pending = vec![(start, slot)];
    let mut seen = BTreeSet::new();
    while let Some((i, current)) = pending.pop() {
        if !seen.insert((i, current)) {
            continue;
        }
        if graph[i].read.is_some_and(|(s, _)| s == current) {
            return true;
        }
        let source = [A, B][current];
        for e in &graph[i].edges {
            for dest in 0..2 {
                if e.args[dest] == source {
                    pending.push((e.to, dest));
                }
            }
        }
    }
    false
}

// Independent forward search for uses. Local definitions end at the outgoing
// row; external roots can be used by any reachable row, including in a cycle.
fn root_uses(graph: &[Block], start: usize) -> (BTreeSet<Arg>, BTreeSet<Arg>) {
    let mut entry = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(i) = stack.pop() {
        if seen.insert(i) {
            for edge in &graph[i].edges {
                entry.extend(edge.args.into_iter().filter(|a| matches!(a, Fixed(_))));
                stack.push(edge.to);
            }
        }
    }
    let mut site = entry.clone();
    for (slot, arg) in [A, B].into_iter().enumerate() {
        if graph[start].read.is_some_and(|(s, _)| s == slot)
            || graph[start].edges.iter().any(|e| e.args.contains(&arg))
        {
            site.insert(arg);
        }
    }
    (site, entry)
}

fn oracle(graph: &[Block]) -> Vec<Facts> {
    let mut states = vec![BTreeSet::new(); graph.len()];
    let mut stack = vec![(0, ENTRY)];
    while let Some((i, [a, b])) = stack.pop() {
        if states[i].insert([a, b]) {
            for e in &graph[i].edges {
                let get = |arg| match arg {
                    Fixed(n) => n,
                    A => a,
                    B => b,
                };
                stack.push((e.to, [get(e.args[0]), get(e.args[1])]));
            }
        }
    }
    states
        .iter()
        .enumerate()
        .map(|(i, pairs)| {
            assert!(!pairs.is_empty());
            let (live, entry) = root_uses(graph, i);
            let fact = Facts {
                minimum: Some(array::from_fn(|s| {
                    pairs.iter().map(|pair| pair[s]).min().unwrap()
                })),
                live,
                entry,
            };
            if let Some((s, index)) = graph[i].read {
                assert_eq!(
                    fact.omit_check(&graph[i]),
                    pairs.iter().all(|p| index < p[s])
                );
            }
            fact
        })
        .collect()
}

// Diamond 0 -> {1,2} -> 3, loop 3 -> 4 -> 3, exit 4 -> 5, cold arm 0 -> 6 -> 7.
fn initial() -> Revision {
    let mut graph = vec![Block::default(); 8];
    for (i, to) in [
        (0, 1),
        (0, 2),
        (1, 3),
        (2, 3),
        (3, 4),
        (4, 3),
        (4, 5),
        (0, 6),
        (6, 7),
    ] {
        graph[i].edges.push(Edge { to, args: ID });
    }
    graph[5].read = Some((0, 7));
    graph[7].read = Some((0, 0));
    Revision {
        number: 0,
        facts: oracle(&graph),
        graph,
    }
}

#[test]
fn local_and_global_edits_pay_different_solver_costs() {
    for n in [8, 32, 128] {
        let mut old = initial().graph;
        for to in old.len()..n {
            old[to - 1].edges.push(Edge { to, args: ID });
            old.push(Block::default());
        }
        let seed = oracle(&old);
        for global in [false, true] {
            let mut graph = old.clone();
            if global {
                for block in &mut graph {
                    for e in &mut block.edges {
                        e.args = SWAP;
                    }
                    block.read = Some((1, 0));
                }
            } else {
                graph[4].edges[0].args = [Fixed(1), B];
            }
            let expected = oracle(&graph);
            let solve = |flow: &Flow| {
                let mut steps = 0;
                let mut facts = seed.clone();
                flow.repair(&graph, &mut facts, || {
                    steps += 1;
                    Ok(())
                })
                .unwrap();
                assert_eq!(facts, expected);
                steps
            };
            let mut flow = Flow::between(&old, &graph).unwrap();
            let affected = solve(&flow);
            // The entry tuple is a constant, not a forward equation.
            flow.forward = (1..n).collect();
            flow.backward = (0..n).collect();
            let full = solve(&flow);
            if global {
                assert_eq!(affected, full);
            } else {
                assert_eq!((affected, full), (24, 3 * (2 * n - 1)));
            }
            println!("{n} blocks, global={global}: {affected}/{full} equation evaluations");
        }
    }
}

#[test]
fn edited_rows_match_concrete_paths_and_physical_home_refusals() {
    let base = initial();
    let rows = [ID, SWAP, [A, A], [Fixed(0), B], [B, Fixed(u64::MAX)]];
    let mut accepted = 0;
    let mut rejected = 0;
    for mut code in 0..rows.len().pow(4) {
        let mut body = base.graph.clone();
        for (i, arm) in [(1, 0), (2, 0), (4, 0), (4, 1)] {
            body[i].edges[arm].args = rows[code % rows.len()];
            code /= rows.len();
        }
        for read in [None, Some((0, 7)), Some((1, 0)), Some((1, u64::MAX))] {
            body[5].read = read;
            let expected = oracle(&body);
            for homes in 0..4 {
                body[3].homes = Some(homes);
                let mut rev = base.clone();
                let result = rev.commit(0, body.clone(), |_| Ok(()));
                let needed = u8::from(expected[3].live.contains(&A))
                    | (u8::from(expected[3].live.contains(&B)) << 1);
                if needed & !homes == 0 {
                    assert_eq!(result, Ok(()));
                    assert_eq!(rev.facts, expected, "{body:?}");
                    accepted += 1;
                } else {
                    assert_eq!(result, Err(Refusal::Unrooted(3)));
                    assert_eq!(rev, base);
                    rejected += 1;
                }
            }
        }
    }
    assert_eq!((accepted, rejected), (2_500, 7_500));
    println!("{accepted} accepted, {rejected} unrooted");
}

#[test]
fn a_late_backedge_revokes_bounds_and_a_deleted_source_cannot_feed_itself() {
    let mut rev = initial();
    let original = rev.clone();
    let mut edited = rev.graph.clone();
    edited[4].edges[0].args = [Fixed(1), B];
    let flow = Flow::between(&rev.graph, &edited).unwrap();
    assert_eq!(flow.forward, BTreeSet::from([3, 4, 5]));
    assert_eq!(flow.backward, BTreeSet::from([0, 1, 2, 3, 4]));
    assert!(rev.facts[5].omit_check(&edited[5]));
    rev.commit(0, edited, |_| Ok(())).unwrap();
    assert_eq!(rev.facts, oracle(&rev.graph));
    assert!(!rev.facts[5].omit_check(&rev.graph[5]));
    // Restoring identity, min(8, old_header=1) is locally stable but wrong.
    let stale = rev.facts[3].minimum.unwrap()[0];
    assert_eq!(stale.min(8), stale);
    rev.commit(1, original.graph, |_| Ok(())).unwrap();
    assert_eq!(rev.facts, original.facts);
}

#[test]
fn redirect_must_invalidate_the_removed_destination_too() {
    let mut rev = initial();
    let mut body = rev.graph.clone();
    body[2].edges[0].args = SWAP;
    rev.commit(0, body.clone(), |_| Ok(())).unwrap();
    body[2].edges[0].to = 5;
    let expected = oracle(&body);
    let mut incomplete = Flow::between(&rev.graph, &body).unwrap();
    incomplete.forward = BTreeSet::from([5]);
    let mut mutant = rev.facts.clone();
    incomplete.repair(&body, &mut mutant, || Ok(())).unwrap();
    assert_eq!(mutant[3].minimum, Some([1, 1]));
    assert_eq!(expected[3].minimum, Some([8, 1]));
    rev.commit(1, body, |_| Ok(())).unwrap();
    assert_eq!(rev.facts, expected);
}

#[test]
fn forward_only_repair_would_admit_a_missing_root() {
    let mut rev = initial();
    let mut body = rev.graph.clone();
    body[3].edges[0].args = [A, A];
    body[3].homes = Some(1);
    rev.commit(0, body.clone(), |_| Ok(())).unwrap();
    let before = rev.clone();
    body[3].edges[0].args = ID;
    let mut incomplete = Flow::between(&rev.graph, &body).unwrap();
    incomplete.backward.clear();
    let mut mutant = rev.facts.clone();
    incomplete.repair(&body, &mut mutant, || Ok(())).unwrap();
    assert_eq!(mutant[3].live, BTreeSet::from([A]));
    assert_eq!(oracle(&body)[3].live, BTreeSet::from([A, B]));
    assert_eq!(rev.commit(1, body, |_| Ok(())), Err(Refusal::Unrooted(3)));
    assert_eq!(rev, before);
}

#[test]
fn simultaneous_arguments_are_not_sequential_assignments() {
    let mut rev = initial();
    let mut body = rev.graph.clone();
    body[4].edges[1].args = SWAP;
    body[5].read = Some((1, 7));
    let mut sequential = body.clone();
    sequential[4].edges[1].args = [B, B];
    assert!(!oracle(&sequential)[5].omit_check(&body[5]));
    rev.commit(0, body, |_| Ok(())).unwrap();
    assert_eq!(rev.facts, oracle(&rev.graph));
    assert!(rev.facts[5].omit_check(&rev.graph[5]));
}

#[test]
fn removing_the_last_read_does_not_remove_the_join_argument() {
    let mut rev = initial();
    let mut body = rev.graph.clone();
    // Isolate the exit row's A from the loop's B-only backedge.
    body[4].edges[0].args = [B, B];
    body[4].homes = Some(3);
    rev.commit(0, body.clone(), |_| Ok(())).unwrap();
    assert!(demanded(&body, 4, 0));
    body[5].read = None;
    assert!(!demanded(&body, 4, 0));
    rev.commit(1, body.clone(), |_| Ok(())).unwrap();
    assert_eq!(rev.facts, oracle(&body));
    assert!(rev.facts[5].live.is_empty());
    assert!(rev.facts[4].entry.is_empty());
    assert_eq!(rev.facts[4].live, BTreeSet::from([A, B]));
    let before = rev.clone();
    body[4].homes = Some(2);
    assert_eq!(
        rev.commit(2, body.clone(), |_| Ok(())),
        Err(Refusal::Unrooted(4))
    );
    assert_eq!(rev, before);
    // Removing the source from the row actually releases the obligation.
    body[4].edges[1].args = [B, B];
    rev.commit(2, body, |_| Ok(())).unwrap();
    assert_eq!(rev.facts[4].live, BTreeSet::from([B]));
    assert_eq!(rev.facts, oracle(&rev.graph));
}

#[test]
fn homes_only_edit_polls_before_commit_without_solving() {
    let mut rev = initial();
    let mut body = rev.graph.clone();
    body[3].homes = Some(3);
    let mut polls = Vec::new();
    assert_eq!(
        rev.commit(0, body.clone(), |point| {
            polls.push(point);
            Err(Refusal::Cancelled)
        }),
        Err(Refusal::Cancelled)
    );
    assert_eq!(polls, [Checkpoint::BeforeCommit]);
    assert_eq!(rev, initial());
    rev.commit(0, body.clone(), |_| Ok(())).unwrap();
    assert_eq!(rev.number, 1);
    assert_eq!(rev.graph, body);
    assert_eq!(rev.facts, initial().facts);
}

#[test]
fn aborted_candidates_leave_only_work_charged() {
    let mut rev = initial();
    let mut body = rev.graph.clone();
    body[1].edges[0].args = SWAP;
    let mut spent = 0;
    let mut one_step = |point| {
        assert_eq!(point, Checkpoint::Equation);
        if spent == 1 {
            return Err(Refusal::Exhausted);
        }
        spent += 1;
        Ok(())
    };
    assert_eq!(
        rev.commit(0, body.clone(), &mut one_step),
        Err(Refusal::Exhausted)
    );
    assert_eq!(spent, 1);
    assert_eq!(rev, initial());
    let mut until_cancel = 4usize;
    assert_eq!(
        rev.commit(0, body.clone(), |point| {
            assert_eq!(point, Checkpoint::Equation);
            until_cancel = until_cancel.checked_sub(1).ok_or(Refusal::Cancelled)?;
            Ok(())
        }),
        Err(Refusal::Cancelled)
    );
    assert_eq!(rev, initial());
    let mut malformed = body.clone();
    malformed[4].edges.pop();
    assert_eq!(rev.commit(0, malformed, |_| Ok(())), Err(Refusal::Invalid));
    assert_eq!(rev, initial());
    rev.commit(0, body, |_| Ok(())).unwrap();
    assert_eq!(rev.facts, oracle(&rev.graph));
    let committed = rev.clone();
    assert_eq!(
        rev.commit(0, initial().graph, |_| panic!("stale")),
        Err(Refusal::Stale)
    );
    assert_eq!(rev, committed);
}
