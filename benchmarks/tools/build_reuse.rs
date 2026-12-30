//! Decision probe for 05. Run with rustc --edition 2024 --test -D warnings.
//! Starts after binding a trusted predecessor, on a dependency edit. One physical
//! document and module per supplier; the consumer checks them in reverse order.
//! Sites are stable within these edits. A lookup reads one supplier bucket;
//! a successful retry publishes checked history alongside the new graph.
//! Pools contain body literals only, not exported constants or their relocations.
//! Counts work, not time or bytes. This is not a Compact verifier or cache format.

use std::{collections::BTreeMap, mem};

use Block::{Erased, Invalid, Leaf, Lookup};

// Top-level declarations with a single type parameter; no lexical parents.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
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

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Block {
    Leaf(u16),
    Lookup(usize, u16), // Supplier and label. Empty selects zero; multiple matches conflict.
    Erased(u16, Application), // Folded literal plus a pre-optimization demand.
    Invalid,
}

impl Block {
    fn width(self) -> usize {
        match self {
            Self::Leaf(n) => n.to_string().len(),
            Self::Erased(n, _) => n.to_string().len() + 8,
            Self::Invalid | Self::Lookup(..) => 1,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Supplier {
    methods: Vec<(u16, u16)>, // (label, result) in declaration order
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

// One bucket read per lookup. Its contents are evidence, not part of the key.
type History = BTreeMap<(Site, Block), Answer>;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Answer {
    bucket: Vec<u16>,
    value: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Generation {
    inputs: Inputs,
    graph: Graph,
    history: History,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Failure {
    Body(Site),
    Ambiguous(Vec<(Site, usize)>),
    Consumer(usize),
    Cancelled,
}

// Independent cold check: scan declarations directly, without consulting the
// candidate's read validator, projected results, or previous generation.
fn clean(inputs: &[Supplier]) -> Result<Generation, Failure> {
    let mut history = History::new();
    let mut errors = Vec::new();
    for (owner, doc) in inputs.iter().enumerate().rev() {
        let mut offset = 0;
        for (slot, &block) in doc.blocks.iter().enumerate() {
            let site = (owner, slot);
            let mut bucket = Vec::new();
            let value = match block {
                Invalid => return Err(Failure::Body(site)),
                Leaf(n) | Erased(n, _) => n,
                Lookup(target, name) => {
                    for &(label, result) in &inputs[target].methods {
                        if label == name {
                            bucket.push(result);
                        }
                    }
                    if bucket.len() > 1 {
                        errors.push((site, offset));
                    }
                    bucket.first().copied().unwrap_or(0)
                }
            };
            history.insert((site, block), Answer { bucket, value });
            offset += block.width();
        }
        if doc.incompatible_signature {
            return Err(Failure::Consumer(owner));
        }
    }
    if !errors.is_empty() {
        return Err(Failure::Ambiguous(errors));
    }
    Ok(Generation {
        inputs: inputs.to_vec(),
        graph: emit(inputs, &history, || Ok(()))?,
        history,
    })
}

// Full emission consumes checked answers; no patch, relocation or remap tables.
fn emit(
    inputs: &[Supplier],
    history: &History,
    mut poll: impl FnMut() -> Result<(), Failure>,
) -> Result<Graph, Failure> {
    let mut output = Graph::default();
    for (owner, doc) in inputs.iter().enumerate() {
        let mut module = Module::default();
        let mut end = 0;
        for (slot, &block) in doc.blocks.iter().enumerate() {
            poll()?;
            let value = match block {
                Leaf(_) | Lookup(..) => history[&((owner, slot), block)].value,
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
    clean(&inputs).unwrap()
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
    IgnoreEmptyRead,
    RefetchPrevious,
    FreezeOrigins,
}

#[derive(Default)]
struct Trial {
    mutation: Mutation,
    cancel_at: Option<usize>,
    polls: usize,
    projected: usize,
    frozen: History,
    frozen_hits: usize,
    prior_hits: usize,
    rechecked: Vec<Site>,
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
        for (slot, &block) in doc.blocks.iter().enumerate() {
            self.poll()?;
            self.projected += 1;
            let bucket = self.read(new, block)?;
            let Some(answer) = solve(block, bucket) else {
                return Ok(None);
            };
            self.frozen.insert(((owner, slot), block), answer);
        }
        let before = &old[owner];
        if before.methods != doc.methods
            || before.incompatible_signature != doc.incompatible_signature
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

    fn read(&mut self, inputs: &[Supplier], block: Block) -> Result<Vec<u16>, Failure> {
        let mut bucket = Vec::new();
        if let Lookup(target, name) = block {
            for &(label, value) in &inputs[target].methods {
                self.poll()?;
                if label == name {
                    bucket.push(value);
                }
            }
        }
        Ok(bucket)
    }

    fn retry(
        &mut self,
        inputs: &[Supplier],
        frozen: &History,
        previous: &History,
    ) -> Result<(Graph, History), Failure> {
        let mut checked = History::new();
        let mut next = History::new();
        let mut errors = Vec::new();
        for (owner, doc) in inputs.iter().enumerate().rev() {
            for (slot, &block) in doc.blocks.iter().enumerate() {
                self.poll()?;
                let site = (owner, slot);
                let key = (site, block);
                let bucket = self.read(inputs, block)?;
                let valid = |answer: &&Answer| {
                    answer.bucket == bucket
                        || (self.mutation == Mutation::IgnoreEmptyRead && answer.bucket.is_empty())
                };
                let projected = frozen.get(&key).filter(valid);
                let answer = if let Some(hit) = projected {
                    self.frozen_hits += 1;
                    hit.clone()
                } else if let Some(hit) = previous.get(&key).filter(valid) {
                    self.prior_hits += 1;
                    hit.clone()
                } else {
                    self.rechecked.push(site);
                    let Some(fresh) = solve(block, bucket) else {
                        if block == Invalid {
                            return Err(Failure::Body(site));
                        }
                        let offset = doc.blocks[..slot].iter().map(|b| b.width()).sum();
                        errors.push((site, offset));
                        continue;
                    };
                    fresh
                };
                self.poll()?;
                // Emission uses the bound answer even if a broken promotion
                // independently loses it or publishes a different payload.
                let promoted = if projected.is_some() && self.mutation == Mutation::RefetchPrevious
                {
                    previous.get(&key)
                } else {
                    Some(&answer)
                };
                if let Some(record) = promoted {
                    next.insert(key, record.clone());
                }
                checked.insert(key, answer);
            }
            if doc.incompatible_signature {
                return Err(Failure::Consumer(owner));
            }
        }
        if !errors.is_empty() {
            return Err(Failure::Ambiguous(errors));
        }
        Ok((emit(inputs, &checked, || self.poll())?, next))
    }

    fn build(
        &mut self,
        prior: &mut Generation,
        inputs: Inputs,
        order: Order,
    ) -> Result<(), Failure> {
        let attempt = self.project(prior, &inputs, order);
        let frozen = mem::take(&mut self.frozen);
        let (graph, history) = match attempt? {
            Some(graph) => (graph, frozen),
            None => {
                self.poll()?;
                self.retries += 1;
                self.retry(&inputs, &frozen, &prior.history)?
            }
        };
        self.poll()?;
        *prior = Generation {
            inputs,
            graph,
            history,
        };
        Ok(())
    }
}

fn solve(block: Block, bucket: Vec<u16>) -> Option<Answer> {
    let value = match block {
        Leaf(n) | Erased(n, _) => n,
        Lookup(..) => match bucket.as_slice() {
            [] => 0,
            [n] => *n,
            _ => return None,
        },
        Invalid => return None,
    };
    Some(Answer { bucket, value })
}

struct Edits {
    owner: usize,
    replacements: BTreeMap<usize, (u16, usize)>,
}

fn supplier(blocks: Vec<Block>) -> Supplier {
    Supplier {
        methods: Vec::new(),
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
    match clean(next) {
        Ok(cold) => {
            assert_eq!(result, Ok(()));
            assert_eq!(
                candidate.graph, cold.graph,
                "{order:?}: {:?} -> {next:?}",
                old.inputs
            );
            assert_eq!(candidate.inputs, *next);
            if trial.retries != 0 {
                assert_eq!(candidate.history, cold.history);
            }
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
    let expected = clean(&next).unwrap().graph;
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
    let expected = clean(&reduced).unwrap().graph;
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
        assert_eq!(current.graph, clean(&next).unwrap().graph);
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
        assert_eq!(clean(&next), Err(expected));
        let trial = check(&old, &next, Order::Deferred);
        assert_eq!((trial.admissions, trial.retries), (0, 1));
    }
}

#[test]
fn sibling_retry_keeps_checked_values_but_revalidates_empty_client_lookups() {
    let mut base = inputs([Leaf(7); 3]);
    base.push(supplier(vec![Leaf(7), Lookup(1, 1), Lookup(1, 2)]));
    let old = prime(base);
    let mut next = old.inputs.clone();
    next[0].blocks[0] = Leaf(111);
    next[1].methods.push((2, 42));
    let hit = check(&old, &next, Order::Deferred);
    assert_eq!((hit.admissions, hit.retries, hit.frozen_hits), (0, 1, 2));
    assert_eq!(hit.prior_hits, 3);
    assert_eq!(hit.rechecked, [(2, 2)]);

    // The new declarations conflict in reverse call order. The unchanged
    // calls move when the client's preceding literal grows from one to three.
    next[1].methods.extend([(2, 43), (1, 8), (1, 9)]);
    for (prefix, first) in [(7, 1), (111, 3)] {
        next[2].blocks[0] = Leaf(prefix);
        assert_eq!(
            clean(&next),
            Err(Failure::Ambiguous(vec![
                ((2, 1), first),
                ((2, 2), first + 1)
            ]))
        );
        let miss = check(&old, &next, Order::Deferred);
        assert_eq!((miss.admissions, miss.retries, miss.frozen_hits), (0, 1, 2));

        let mut stale = old.clone();
        let mut broken = Trial {
            mutation: Mutation::IgnoreEmptyRead,
            ..Trial::default()
        };
        broken
            .build(&mut stale, next.clone(), Order::Deferred)
            .unwrap();
        assert_ne!(stale, old, "ignoring absence published a rejected edit");
    }
}

#[test]
fn promotion_keeps_the_validated_payload_not_the_previous_same_key() {
    let call = Lookup(0, 5);
    let key = ((0, 0), call);
    let mut old = prime(inputs([call, Leaf(7), Leaf(7)]));
    assert!(old.history[&key].bucket.is_empty());
    let frozen_only = ((0, 1), Leaf(7));
    old.history.remove(&frozen_only); // Optional eviction, not a source edit.
    for value in [0, 42] {
        let mut next = old.inputs.clone();
        next[0].methods.push((5, value));
        let cold = clean(&next).unwrap();
        assert_eq!(cold.history[&key].bucket, [value]);
        assert_eq!(cold.graph == old.graph, value == 0);
        assert!(cold.history.contains_key(&frozen_only));
        let trial = check(&old, &next, Order::Deferred);
        assert_eq!(
            (trial.retries, trial.frozen_hits, trial.prior_hits),
            (1, 2, 1)
        );
        assert!(trial.rechecked.is_empty());

        let mut stale = old.clone();
        let mut broken = Trial {
            mutation: Mutation::RefetchPrevious,
            ..Trial::default()
        };
        broken.build(&mut stale, next, Order::Deferred).unwrap();
        assert_eq!(stale.graph, cold.graph);
        assert_eq!(stale.history[&key], old.history[&key]);
        assert!(!stale.history.contains_key(&frozen_only));
        assert_ne!(stale.history, cold.history);
    }
}

#[test]
fn every_poll_can_abort_without_replacing_the_generation_or_retrying_after_cancel() {
    let base = inputs([Leaf(7); 3]);
    let calls = inputs([Lookup(0, 5), Leaf(7), Lookup(0, 5)]);
    let mut added = calls.clone();
    added[0].methods.push((5, 42));
    let mut conflict = added.clone();
    conflict[0].methods.push((5, 43));
    for (before, next) in [
        (base.clone(), inputs([Leaf(111), Leaf(7), Leaf(7)])),
        (base.clone(), inputs([Erased(7, PICK_I64); 3])),
        (base, inputs([Invalid; 3])),
        (calls.clone(), added),
        (calls, conflict),
    ] {
        let old = prime(before);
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
        let expected = clean(&next).unwrap().graph;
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
            Mutation::None
            | Mutation::SameSiteIsSameDemand
            | Mutation::IgnoreEmptyRead
            | Mutation::RefetchPrevious => unreachable!(),
        }
    }
}
