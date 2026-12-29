//! Decision probe for 05. Run with rustc --edition 2024 --test -D warnings.
//! Starts after binding a trusted predecessor, on a dependency edit. One physical
//! document and module per supplier; the consumer checks them in reverse order.
//! Pools contain body literals only, not exported constants or their relocations.
//! Counts work, not time or bytes. This is not a Compact verifier or cache format.

use std::{collections::BTreeMap, mem};

use Block::{Erased, Invalid, Leaf};

// Top-level declarations with a single type parameter; no lexical parents.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Application {
    declaration: &'static str,
    argument: &'static str,
}

const PICK_I64: Application = Application {
    declaration: "rules::pick",
    argument: "i64",
};
const PICK_BOOL: Application = Application {
    argument: "bool",
    ..PICK_I64
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Block {
    Leaf(u16),
    Erased(u16, Application), // Folded literal plus a pre-optimization demand.
    Invalid,
}

impl Block {
    fn width(self) -> usize {
        match self {
            Self::Leaf(n) => n.to_string().len(),
            Self::Erased(n, _) => n.to_string().len() + 8,
            Self::Invalid => 1,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Supplier {
    incompatible_signature: bool,
    blocks: Vec<Block>,
}

type Inputs = Vec<Supplier>;
type Site = (usize, usize);

#[derive(Clone, Debug, Eq, PartialEq)]
struct Row {
    literal: usize,
    end: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Module {
    pool: Vec<u16>,
    rows: Vec<Row>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Graph {
    modules: Vec<Module>,
    instances: Vec<Application>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Generation {
    inputs: Inputs,
    graph: Graph,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Failure {
    Body(Site),
    Consumer(usize),
    Cancelled,
}

// Independent full compiler: no old graph, edit classification, relocation or
// remap tables. Diagnostic order is not the order in which edits are found.
fn clean(
    inputs: &[Supplier],
    mut poll: impl FnMut() -> Result<(), Failure>,
) -> Result<Graph, Failure> {
    for (owner, doc) in inputs.iter().enumerate().rev() {
        for (slot, block) in doc.blocks.iter().enumerate() {
            poll()?;
            if *block == Block::Invalid {
                return Err(Failure::Body((owner, slot)));
            }
        }
        if doc.incompatible_signature {
            return Err(Failure::Consumer(owner));
        }
    }
    let mut output = Graph::default();
    for doc in inputs {
        let mut module = Module::default();
        let mut end = 0;
        for block in &doc.blocks {
            poll()?;
            let value = match *block {
                Block::Leaf(n) => n,
                Block::Erased(n, key) => {
                    if !output.instances.contains(&key) {
                        output.instances.push(key);
                    }
                    n
                }
                Block::Invalid => unreachable!(),
            };
            let literal = module
                .pool
                .iter()
                .position(|v| *v == value)
                .unwrap_or_else(|| {
                    module.pool.push(value);
                    module.pool.len() - 1
                });
            end += block.width();
            module.rows.push(Row { literal, end });
        }
        output.modules.push(module);
    }
    Ok(output)
}

fn prime(inputs: Inputs) -> Generation {
    let graph = clean(&inputs, || Ok(())).unwrap();
    Generation { inputs, graph }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    Eager,
    Deferred,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mutation {
    #[default]
    None,
    IgnoreOldDemand,
    IgnoreNewDemand,
    SameSiteIsSameDemand,
    IgnoreOtherPackages,
    FreezeOrigins,
}

#[derive(Default)]
struct Trial {
    mutation: Mutation,
    cancel_at: Option<usize>,
    polls: usize,
    projected: usize,
    admissions: usize,
    inspected: usize,
    directory_visits: usize,
    remapped: usize,
    patched: usize,
    retries: usize,
}

impl Trial {
    fn poll(&mut self) -> Result<(), Failure> {
        self.polls += 1;
        if Some(self.polls) == self.cancel_at {
            return Err(Failure::Cancelled);
        }
        Ok(())
    }

    // The model's fallible admission checks dimensions, literal references
    // and ranges, then gives the assembler a private, consumable graph.
    fn admit(&mut self, old: &Generation) -> Result<Option<Graph>, Failure> {
        self.admissions += 1;
        let graph = &old.graph;
        if graph.modules.len() != old.inputs.len() {
            return Ok(None);
        }
        for (module, doc) in graph.modules.iter().zip(&old.inputs) {
            if module.rows.len() != doc.blocks.len() {
                return Ok(None);
            }
            let mut end = 0;
            for (row, block) in module.rows.iter().zip(&doc.blocks) {
                self.poll()?;
                self.inspected += 1;
                end += block.width();
                if row.literal >= module.pool.len() || row.end != end {
                    return Ok(None);
                }
            }
        }
        Ok(Some(graph.clone()))
    }

    fn prove(
        &mut self,
        old: &[Supplier],
        new: &[Supplier],
        owner: usize,
    ) -> Result<Option<Edits>, Failure> {
        let doc = &new[owner];
        for block in &doc.blocks {
            self.poll()?;
            self.projected += 1;
            if *block == Block::Invalid {
                return Ok(None);
            }
        }
        let before = &old[owner];
        if before.incompatible_signature != doc.incompatible_signature
            || before.blocks.len() != doc.blocks.len()
        {
            return Ok(None);
        }
        let mut replacements = BTreeMap::new();
        for (slot, (&a, &b)) in before.blocks.iter().zip(&doc.blocks).enumerate() {
            self.poll()?;
            if a == b {
                continue;
            }
            if self.mutation == Mutation::SameSiteIsSameDemand
                && let (Erased(_, _), Erased(value, _)) = (a, b)
            {
                replacements.insert(slot, (value, b.width()));
                continue;
            }
            if !matches!(a, Block::Leaf(_)) && self.mutation != Mutation::IgnoreOldDemand {
                return Ok(None);
            }
            let value = match b {
                Block::Leaf(n) => n,
                Block::Erased(n, _) if self.mutation == Mutation::IgnoreNewDemand => n,
                _ => return Ok(None),
            };
            replacements.insert(slot, (value, b.width()));
        }
        for (a, b) in old.iter().zip(new).skip(owner + 1) {
            self.poll()?;
            if self.mutation != Mutation::IgnoreOtherPackages && a != b {
                return Ok(None);
            }
        }
        Ok(Some(Edits {
            owner,
            replacements,
        }))
    }

    // All rows are visited. Only the edited module rebuilds its first-use pool;
    // a retained operand there may move even when its literal is unchanged.
    fn assemble(&mut self, mut graph: Graph, edits: Edits) -> Result<Graph, Failure> {
        for (owner, module) in graph.modules.iter_mut().enumerate() {
            let old_pool = (owner == edits.owner).then(|| mem::take(&mut module.pool));
            let mut slots = BTreeMap::new();
            let (mut old_end, mut new_end) = (0, 0);
            for (slot, row) in module.rows.iter_mut().enumerate() {
                self.poll()?;
                self.directory_visits += 1;
                let Some(pool) = &old_pool else { continue };
                self.remapped += 1;
                let (value, width) = match edits.replacements.get(&slot) {
                    Some(replacement) => {
                        self.patched += 1;
                        *replacement
                    }
                    None => (pool[row.literal], row.end - old_end),
                };
                old_end = row.end;
                new_end += width;
                if self.mutation != Mutation::FreezeOrigins {
                    row.end = new_end;
                }
                row.literal = *slots.entry(value).or_insert_with(|| {
                    module.pool.push(value);
                    module.pool.len() - 1
                });
            }
        }
        Ok(graph)
    }

    fn project(
        &mut self,
        old: &Generation,
        new: &[Supplier],
        order: Order,
    ) -> Result<Option<Graph>, Failure> {
        if old.inputs.len() != new.len() {
            return Ok(None);
        }
        for (owner, (a, b)) in old.inputs.iter().zip(new).enumerate() {
            self.poll()?;
            if a == b {
                continue;
            }
            let early = if order == Order::Eager {
                let Some(graph) = self.admit(old)? else {
                    return Ok(None);
                };
                Some(graph)
            } else {
                None
            };
            let Some(edits) = self.prove(&old.inputs, new, owner)? else {
                return Ok(None);
            };
            let base = match early {
                Some(graph) => graph,
                None => {
                    let Some(graph) = self.admit(old)? else {
                        return Ok(None);
                    };
                    graph
                }
            };
            return self.assemble(base, edits).map(Some);
        }
        Ok(None)
    }

    fn build(
        &mut self,
        prior: &mut Generation,
        inputs: Inputs,
        order: Order,
    ) -> Result<(), Failure> {
        let graph = match self.project(prior, &inputs, order)? {
            Some(graph) => graph,
            None => {
                self.poll()?;
                self.retries += 1;
                clean(&inputs, || self.poll())?
            }
        };
        self.poll()?;
        *prior = Generation { inputs, graph };
        Ok(())
    }
}

struct Edits {
    owner: usize,
    replacements: BTreeMap<usize, (u16, usize)>,
}

fn supplier(blocks: Vec<Block>) -> Supplier {
    Supplier {
        incompatible_signature: false,
        blocks,
    }
}

fn inputs([a, b, c]: [Block; 3]) -> Inputs {
    vec![supplier(vec![a, b]), supplier(vec![c])]
}

fn check(old: &Generation, next: &Inputs, order: Order) -> Trial {
    let mut candidate = old.clone();
    let mut trial = Trial::default();
    let result = trial.build(&mut candidate, next.clone(), order);
    match clean(next, || Ok(())) {
        Ok(graph) => {
            assert_eq!(result, Ok(()));
            assert_eq!(
                candidate.graph, graph,
                "{order:?}: {:?} -> {next:?}",
                old.inputs
            );
            assert_eq!(candidate.inputs, *next);
        }
        Err(error) => {
            assert_eq!(result, Err(error));
            assert_eq!(candidate, *old);
        }
    }
    assert!(trial.admissions <= 1 && trial.retries <= 1);
    trial
}

#[test]
fn all_three_block_edits_match_clean_and_take_the_expected_routes() {
    let alphabet = [
        Leaf(7),
        Leaf(111),
        Erased(7, PICK_I64),
        Erased(7, PICK_BOOL),
        Invalid,
    ];
    let cases = |n: usize| {
        (0..n.pow(3))
            .map(move |i| inputs([alphabet[i % n], alphabet[i / n % n], alphabet[i / n / n]]))
    };
    let (mut edits, mut hits, mut saved) = (0, 0, 0);
    for before in cases(4) {
        let old = prime(before);
        for next in cases(5).filter(|next| *next != old.inputs) {
            let eager = check(&old, &next, Order::Eager);
            let deferred = check(&old, &next, Order::Deferred);
            assert_eq!(eager.inspected, 3);
            assert_eq!(eager.projected, deferred.projected);
            assert_eq!(eager.patched, deferred.patched);
            assert_eq!(eager.retries, deferred.retries);
            assert_eq!(deferred.admissions + deferred.retries, 1);
            assert_eq!(deferred.patched > 0, deferred.retries == 0);
            edits += 1;
            hits += deferred.admissions;
            saved += eager.inspected - deferred.inspected;
        }
    }
    assert_eq!((edits, hits, saved), (7936, 112, 23472));
}

#[test]
fn same_site_and_literal_can_replace_a_concrete_application() {
    let old = prime(inputs([Erased(7, PICK_I64), Leaf(7), Leaf(7)]));
    let next = inputs([Erased(7, PICK_BOOL), Leaf(7), Leaf(7)]);
    let expected = clean(&next, || Ok(())).unwrap();
    assert_eq!(old.graph.modules, expected.modules);
    assert_eq!(old.graph.instances, [PICK_I64]);
    assert_eq!(expected.instances, [PICK_BOOL]);
    for order in [Order::Eager, Order::Deferred] {
        let trial = check(&old, &next, order);
        assert_eq!((trial.retries, trial.patched), (1, 0));
    }

    let mut stale = old;
    let mut broken = Trial {
        mutation: Mutation::SameSiteIsSameDemand,
        ..Trial::default()
    };
    broken.build(&mut stale, next, Order::Deferred).unwrap();
    assert_eq!((broken.patched, broken.retries), (1, 0));
    assert_eq!(stale.graph.modules, expected.modules);
    assert_eq!(stale.graph.instances, [PICK_I64]);
    assert_ne!(stale.graph.instances, expected.instances);
}

#[test]
fn duplicate_specializations_share_one_instance_in_first_demand_order() {
    let other = Application {
        declaration: "rules::other",
        ..PICK_I64
    };
    let repeated = Erased(7, PICK_I64);
    let old = prime(inputs([repeated, Erased(111, other), repeated]));
    assert_eq!(old.graph.instances, [PICK_I64, other]);
    let reduced = inputs([repeated, Erased(111, other), Leaf(7)]);
    let expected = clean(&reduced, || Ok(())).unwrap();
    assert_eq!(expected.instances, [PICK_I64, other]);
    // Removing one use is still not a proven independent leaf edit.
    assert_eq!(check(&old, &reduced, Order::Deferred).retries, 1);

    let mut retained = prime(inputs([repeated, Leaf(7), repeated]));
    let mut trial = Trial::default();
    trial
        .build(
            &mut retained,
            inputs([repeated, Leaf(111), repeated]),
            Order::Deferred,
        )
        .unwrap();
    assert_eq!((trial.patched, trial.retries), (1, 0));
    assert_eq!(retained.graph.instances, [PICK_I64]);
}

#[test]
fn pool_splits_remap_only_rows_in_the_edited_module() {
    let old = prime(inputs([Leaf(7); 3]));
    for module in &old.graph.modules {
        assert_eq!(module.pool, [7]);
        assert_eq!(module.rows[0].literal, 0);
    }
    let next = inputs([Leaf(111), Leaf(7), Leaf(7)]);
    for order in [Order::Eager, Order::Deferred] {
        let mut current = old.clone();
        let mut trial = Trial::default();
        trial.build(&mut current, next.clone(), order).unwrap();
        assert_eq!(current.graph, clean(&next, || Ok(())).unwrap());
        assert_eq!(
            (trial.directory_visits, trial.remapped, trial.patched),
            (3, 2, 1)
        );
        let a = &current.graph.modules[0];
        assert_eq!(a.pool, [111, 7]);
        assert_eq!((a.rows[0].literal, a.rows[1].literal), (0, 1));
        assert_eq!(current.graph.modules[1], old.graph.modules[1]);

        // Index 1 exists in A but not in B. Admission must check B's pool.
        current.graph.modules[1].rows[0].literal = 1;
        let damaged = check(&current, &old.inputs, order);
        assert_eq!(
            (damaged.inspected, damaged.retries, damaged.remapped),
            (3, 1, 0)
        );
    }
}

#[test]
fn small_changes_in_a_wide_root_and_a_late_admission_failure() {
    let mut old = prime(vec![supplier(vec![Leaf(7), Leaf(7)]); 4096]);
    let mut next = old.inputs.clone();
    next[0].blocks[0] = Leaf(111);
    for order in [Order::Eager, Order::Deferred] {
        let hit = check(&old, &next, order);
        assert_eq!((hit.directory_visits, hit.remapped), (8192, 2));
        assert_eq!(
            (hit.projected, hit.inspected, hit.patched, hit.retries),
            (2, 8192, 1, 0)
        );
        let mut mixed = next.clone();
        mixed.last_mut().unwrap().blocks[1] = Erased(7, PICK_I64);
        let miss = check(&old, &mixed, order);
        assert_eq!((miss.directory_visits, miss.remapped), (0, 0));
        assert_eq!((miss.projected, miss.patched, miss.retries), (2, 0, 1));
        assert_eq!(miss.inspected, if order == Order::Eager { 8192 } else { 0 });
    }
    old.graph.modules.last_mut().unwrap().rows[1].literal = usize::MAX;
    for order in [Order::Eager, Order::Deferred] {
        let miss = check(&old, &next, order);
        assert_eq!((miss.inspected, miss.patched, miss.retries), (8192, 0, 1));
        assert_eq!(miss.projected, if order == Order::Eager { 0 } else { 2 });
    }
}

#[test]
fn consumer_only_and_earlier_root_errors_require_retry() {
    let old = prime(inputs([Leaf(7); 3]));
    let mut changed = old.inputs.clone();
    changed[0].incompatible_signature = true;
    for (next, expected) in [
        (changed, Failure::Consumer(0)),
        (inputs([Invalid, Leaf(7), Invalid]), Failure::Body((1, 0))),
    ] {
        assert_eq!(clean(&next, || Ok(())), Err(expected));
        let trial = check(&old, &next, Order::Deferred);
        assert_eq!((trial.admissions, trial.retries), (0, 1));
    }
}

#[test]
fn every_poll_can_abort_without_replacing_the_generation_or_retrying_after_cancel() {
    let old = prime(inputs([Leaf(7); 3]));
    for next in [
        inputs([Leaf(111), Leaf(7), Leaf(7)]),
        inputs([Erased(7, PICK_I64); 3]),
        inputs([Invalid; 3]),
    ] {
        for order in [Order::Eager, Order::Deferred] {
            let reference = check(&old, &next, order);
            for at in 1..=reference.polls {
                let mut prior = old.clone();
                let mut trial = Trial {
                    cancel_at: Some(at),
                    ..Trial::default()
                };
                assert_eq!(
                    trial.build(&mut prior, next.clone(), order),
                    Err(Failure::Cancelled)
                );
                assert_eq!(trial.polls, at);
                assert_eq!(prior, old);
                check(&prior, &next, order);
            }
        }
    }
}

#[test]
fn unsound_shortcuts_are_detected_by_the_oracle() {
    let leaf = [Leaf(7); 3];
    let hidden = [Erased(7, PICK_I64), Leaf(7), Leaf(7)];
    for (mutation, before, after) in [
        (Mutation::IgnoreOldDemand, hidden, leaf),
        (Mutation::IgnoreNewDemand, leaf, hidden),
        (
            Mutation::IgnoreOtherPackages,
            leaf,
            [Leaf(111), Leaf(7), Leaf(42)],
        ),
        (Mutation::FreezeOrigins, leaf, [Leaf(111), Leaf(7), Leaf(7)]),
    ] {
        let mut old = prime(inputs(before));
        let next = inputs(after);
        check(&old, &next, Order::Deferred);
        let expected = clean(&next, || Ok(())).unwrap();
        let mut broken = Trial {
            mutation,
            ..Trial::default()
        };
        broken.build(&mut old, next, Order::Deferred).unwrap();
        assert_eq!((broken.admissions, broken.retries), (1, 0));
        match mutation {
            Mutation::IgnoreOldDemand | Mutation::IgnoreNewDemand => {
                assert_ne!(old.graph.instances, expected.instances)
            }
            Mutation::IgnoreOtherPackages => {
                assert_ne!(old.graph.modules[1].pool, expected.modules[1].pool)
            }
            Mutation::FreezeOrigins => {
                assert_ne!(
                    old.graph.modules[0].rows[1].end,
                    expected.modules[0].rows[1].end
                )
            }
            Mutation::None | Mutation::SameSiteIsSameDemand => unreachable!(),
        }
    }
}
