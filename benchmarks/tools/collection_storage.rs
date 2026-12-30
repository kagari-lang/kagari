//! Proposal 14: hash index work, not a timing harness or a Kagari runtime.
//! rustc --edition 2024 --test -D warnings benchmarks/tools/collection_storage.rs
//! Small, bounded inputs. Rows stand for occupied Buffer slots; object IDs
//! distinguish equal keys. No allocator, GC, Host, callbacks or machine code.

use std::{collections::BTreeMap, mem};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Current,
    Singleton,
    Touched,
    Backlink,
}

impl Policy {
    fn tracks_deleted(self) -> bool {
        matches!(self, Self::Touched | Self::Backlink)
    }
}

const POLICIES: [Policy; 4] = [
    Policy::Current,
    Policy::Singleton,
    Policy::Touched,
    Policy::Backlink,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    key: u32,
    identity: u32,
    value: u32,
    hash: u64,
}

fn row(key: u32, identity: u32) -> Row {
    Row {
        key,
        identity,
        value: identity + 100,
        hash: u64::from(key),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Work {
    probes: usize,
    backlink_reads: usize,
    reset_stores: usize,
    dead_moves: usize,
    rebuilds: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Empty,
    Deleted,
    Live(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Table {
    policy: Policy,
    rows: Vec<Option<Row>>,
    positions: Vec<u32>,
    slots: Vec<u32>,
    used: usize,
    len: usize,
    revision: u64,
}

impl Table {
    fn new(policy: Policy, size: usize) -> Self {
        assert!(size >= 8 && size.is_power_of_two() && u32::try_from(size).is_ok());
        Self {
            policy,
            rows: vec![None; size],
            positions: vec![0; size],
            slots: vec![0; size - size / 4],
            used: 0,
            len: 0,
            revision: 0,
        }
    }

    fn capacity(&self) -> usize {
        if self.len == 0 {
            self.slots.len()
        } else {
            self.len + (self.slots.len() - self.used)
        }
    }

    fn state(&self, bucket: usize, work: &mut Work) -> State {
        let p = self.positions[bucket] as usize;
        if p == 0 {
            return State::Empty;
        }
        if !self.policy.tracks_deleted() {
            return if p == 1 {
                State::Deleted
            } else {
                State::Live(p - 2)
            };
        }
        if self.policy == Policy::Backlink {
            if p > self.used {
                return State::Empty;
            }
            work.backlink_reads += 1;
            if self.slots[p - 1] as usize != bucket {
                return State::Empty;
            }
        }
        if p > self.len {
            State::Deleted
        } else {
            State::Live(p - 1)
        }
    }

    fn buckets(&self, hash: u64) -> impl Iterator<Item = usize> + use<> {
        let size = self.rows.len();
        let mut bucket = ((hash ^ (hash >> 32)) & (size - 1) as u64) as usize;
        (1..=size).map(move |step| {
            let result = bucket;
            bucket = (bucket + step) & (size - 1);
            result
        })
    }

    fn probe(&self, key: u32, hash: u64, work: &mut Work) -> (usize, State) {
        let mut deleted = None;
        for b in self.buckets(hash) {
            work.probes += 1;
            let state = self.state(b, work);
            match state {
                State::Empty => return deleted.unwrap_or((b, state)),
                State::Deleted => {
                    deleted.get_or_insert((b, state));
                }
                State::Live(_) => {
                    let r = self.rows[b].unwrap();
                    if r.hash == hash && r.key == key {
                        return (b, state);
                    }
                }
            }
        }
        panic!("no terminating empty bucket")
    }

    fn lookup(&self, key: u32, hash: u64, work: &mut Work) -> Option<(usize, usize)> {
        if self.len == 0 {
            return None;
        }
        let (b, State::Live(i)) = self.probe(key, hash, work) else {
            return None;
        };
        Some((b, i))
    }

    // A loop may stop after any prefix, including the final store before
    // publishing used = 0. Empty lookups must ignore partial resets.
    fn reset(&mut self, budget: usize, work: &mut Work) -> bool {
        assert_eq!(self.len, 0);
        if self.used == 0 {
            return true;
        }
        let (count, by_slot) = match self.policy {
            Policy::Singleton if self.used == 1 => (1, true),
            Policy::Current | Policy::Singleton => (self.positions.len(), false),
            Policy::Touched => (self.used, true),
            Policy::Backlink => (0, false),
        };
        for i in 0..count.min(budget) {
            let b = if by_slot { self.slots[i] as usize } else { i };
            self.positions[b] = 0;
            work.reset_stores += 1;
        }
        if count != 0 && budget <= count {
            return false;
        }
        self.used = 0;
        true
    }

    fn bind(&mut self, index: usize, bucket: usize) {
        self.slots[index] = u32::try_from(bucket).unwrap();
        let base = if self.policy.tracks_deleted() { 1 } else { 2 };
        self.positions[bucket] = u32::try_from(index + base).unwrap();
    }

    fn append(&mut self, b: usize, state: State, row: Row, work: &mut Work) {
        // The first dead bucket loses its place to the new live bucket.
        // Move it to the new end or to the reused tombstone's former place.
        if self.policy.tracks_deleted() && self.len < self.used {
            let dest = if state == State::Empty {
                self.used
            } else {
                self.positions[b] as usize - 1
            };
            if dest != self.len {
                self.bind(dest, self.slots[self.len] as usize);
                work.dead_moves += 1;
            }
        }
        self.used += usize::from(state == State::Empty);
        self.bind(self.len, b);
        self.rows[b] = Some(row);
        self.len += 1;
    }

    // Build privately; no equality decisions on existing keys. The budget
    // counts staged rows, not bytes. Include any pending insert in the budget.
    fn rebuild(
        &mut self,
        size: usize,
        pending: Option<Row>,
        budget: usize,
        work: &mut Work,
    ) -> bool {
        work.rebuilds += 1;
        let mut next = Self::new(self.policy, size);
        next.revision = self.revision + u64::from(pending.is_some());
        for row in self.iter().chain(pending) {
            if next.len == budget {
                return false;
            }
            let b = next
                .buckets(row.hash)
                .find(|&b| next.positions[b] == 0)
                .unwrap();
            next.bind(next.len, b);
            next.rows[b] = Some(row);
            next.len += 1;
        }
        next.used = next.len;
        *self = next;
        true
    }

    fn reserve(&mut self, additional: usize, budget: usize, work: &mut Work) -> bool {
        let Some(needed) = self.len.checked_add(additional) else {
            return false;
        };
        if needed <= self.capacity() {
            return true;
        }
        let mut size = self.rows.len();
        while needed > size - size / 4 {
            let Some(larger) = size.checked_mul(2) else {
                return false;
            };
            size = larger;
        }
        self.rebuild(size, None, budget, work)
    }

    fn insert(&mut self, row: Row, work: &mut Work) -> Option<u32> {
        self.try_insert(row, work, false).unwrap()
    }

    fn try_insert(
        &mut self,
        row: Row,
        work: &mut Work,
        fail_hash: bool,
    ) -> Result<Option<u32>, ()> {
        if self.len == 0 {
            assert!(self.reset(usize::MAX, work));
        }
        if fail_hash {
            return Err(());
        }
        let (b, state) = self.probe(row.key, row.hash, work);
        if let State::Live(_) = state {
            let old = self.rows[b].unwrap();
            self.rows[b] = Some(Row {
                value: row.value,
                ..old
            });
            return Ok(Some(old.value));
        }
        if state == State::Empty && self.used == self.slots.len() {
            let size = self.rows.len();
            let grow = self.len + 1 > size / 2;
            assert!(self.rebuild(
                if grow { size * 2 } else { size },
                Some(row),
                usize::MAX,
                work
            ));
        } else {
            self.append(b, state, row, work);
            self.revision += 1;
        }
        Ok(None)
    }

    fn erase(&mut self, key: u32, hash: u64) -> Option<u32> {
        let (b, index) = self.lookup(key, hash, &mut Work::default())?;
        let old = self.rows[b].take().unwrap();
        self.len -= 1;
        self.bind(index, self.slots[self.len] as usize);
        if !self.policy.tracks_deleted() {
            self.positions[b] = 1;
        } else {
            self.bind(self.len, b);
        }
        self.revision += 1;
        Some(old.value)
    }

    fn clear(&mut self) {
        self.rows.fill(None);
        self.len = 0;
        self.revision += 1;
    }

    fn iter(&self) -> impl Iterator<Item = Row> + '_ {
        self.iter_visiting_slots(|| {})
    }

    fn iter_visiting_slots<'a>(
        &'a self,
        mut visit: impl FnMut() + 'a,
    ) -> impl Iterator<Item = Row> + 'a {
        self.slots[..self.len]
            .iter()
            .inspect(move |_| visit())
            .map(|&b| self.rows[b as usize].unwrap())
    }
}

// No hashing, probe sequence, inverse index or tombstones in the oracle.
// Separately record this implementation's order, not a public ordering promise.
#[derive(Default)]
struct Oracle {
    entries: BTreeMap<u32, Row>,
    order: Vec<u32>,
    revision: u64,
}

impl Oracle {
    fn insert(&mut self, row: Row) -> Option<u32> {
        if let Some(old) = self.entries.get_mut(&row.key) {
            return Some(mem::replace(&mut old.value, row.value));
        }
        self.entries.insert(row.key, row);
        self.order.push(row.key);
        self.revision += 1;
        None
    }

    fn erase(&mut self, key: u32) -> Option<u32> {
        let old = self.entries.remove(&key)?;
        let index = self.order.iter().position(|&k| k == key).unwrap();
        self.order.swap_remove(index);
        self.revision += 1;
        Some(old.value)
    }

    fn check(&self, table: &Table) {
        assert_eq!(table.revision, self.revision);
        assert_eq!(table.len, self.entries.len());
        assert!(table.len <= table.used && table.used <= table.slots.len());
        assert!(table.iter().eq(self.order.iter().map(|k| self.entries[k])));
        // Sparse scan also detects duplicate or retained rows outside the prefix.
        let mut sparse: Vec<_> = table.rows.iter().flatten().copied().collect();
        sparse.sort_by_key(|r| r.key);
        assert!(sparse.into_iter().eq(self.entries.values().copied()));
        for r in self.entries.values() {
            let (b, i) = table.lookup(r.key, r.hash, &mut Work::default()).unwrap();
            assert_eq!(table.rows[b], Some(*r));
            assert_eq!(table.slots[i] as usize, b);
        }
        if table.len != 0 {
            let mut nonempty = 0;
            for (b, slot) in table.rows.iter().enumerate() {
                let state = table.state(b, &mut Work::default());
                assert_eq!(matches!(state, State::Live(_)), slot.is_some());
                nonempty += usize::from(state != State::Empty);
            }
            assert_eq!(nonempty, table.used);
        }
        if table.policy.tracks_deleted() {
            for i in 0..table.used {
                assert_eq!(table.positions[table.slots[i] as usize] as usize, i + 1);
            }
        }
    }
}

#[test]
fn differential_histories_with_full_and_partial_hash_collisions() {
    for mask in [0, 7, 63] {
        let mut tables = POLICIES.map(|p| Table::new(p, 8));
        let mut oracle = Oracle::default();
        let mut seed = 137u32;
        for step in 0..4096 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let key = (seed >> 16) % 48;
            let hash = u64::from(key & mask) << 32;
            match seed >> 24 {
                0..=2 => {
                    oracle.entries.clear();
                    oracle.order.clear();
                    oracle.revision += 1;
                    for t in &mut tables {
                        t.clear();
                    }
                }
                3..=7 => {
                    let n = (seed >> 8) as usize % 24;
                    for t in &mut tables {
                        assert!(t.reserve(n, usize::MAX, &mut Work::default()));
                        assert!(t.capacity() >= oracle.entries.len() + n);
                    }
                }
                8..=98 => {
                    let expected = oracle.erase(key);
                    for t in &mut tables {
                        assert_eq!(t.erase(key, hash), expected);
                    }
                }
                _ => {
                    let item = Row {
                        hash,
                        ..row(key, step)
                    };
                    let expected = oracle.insert(item);
                    for t in &mut tables {
                        assert_eq!(t.insert(item, &mut Work::default()), expected);
                    }
                }
            }
            for t in &tables {
                oracle.check(t);
                assert_eq!(t.capacity(), tables[0].capacity());
                assert_eq!(t.used, tables[0].used);
            }
        }
    }
}

#[test]
fn deletion_is_not_empty_and_does_not_end_an_equal_key_search() {
    for p in POLICIES {
        let mut t = Table::new(p, 8);
        let mut w = Work::default();
        let colliding = |k, id| Row {
            hash: 7,
            ..row(k, id)
        };
        for key in 1..=3 {
            t.insert(colliding(key, key), &mut w);
        }
        assert_eq!(t.erase(1, 7), Some(101));
        let mut broken = t.clone();
        broken.positions[7] = 0;
        assert_eq!(broken.lookup(3, 7, &mut w), None);
        assert_eq!(t.insert(colliding(3, 90), &mut w), Some(103));
        assert_eq!(
            t.iter().next(),
            Some(Row {
                value: 190,
                ..colliding(3, 3)
            })
        );
        assert_eq!((t.len, t.used, t.revision), (2, 3, 4));
        t.insert(colliding(4, 4), &mut w);
        assert_eq!((t.len, t.used, t.revision), (3, 3, 5));
    }
}

#[test]
fn clear_or_last_erase_reset_can_restart_at_every_prefix() {
    for p in POLICIES {
        for clear in [false, true] {
            let mut initial = Table::new(p, 8);
            let mut w = Work::default();
            for key in [7, 3, 5] {
                initial.insert(row(key, key), &mut w);
            }
            initial.erase(3, 3);
            if clear {
                initial.clear();
            } else {
                initial.erase(7, 7);
                initial.erase(5, 5);
            }
            let count = match p {
                Policy::Current | Policy::Singleton => 8,
                Policy::Touched => 3,
                Policy::Backlink => 0,
            };
            for stop in 0..=count {
                let mut t = initial.clone();
                let mut w = Work::default();
                assert_eq!(t.reset(stop, &mut w), count == 0);
                assert_eq!(w.reset_stores, stop);
                assert_eq!(t.used, if count == 0 { 0 } else { initial.used });
                assert_eq!(t.slots, initial.slots);
                if stop == count && count != 0 {
                    assert!(t.positions.iter().all(|&p| p == 0));
                }
                assert_eq!(t.capacity(), 6);
                assert_eq!(t.lookup(7, 7, &mut w), None);
                assert!(t.rows.iter().all(Option::is_none));
                for key in [1, 3, 5, 7, 2, 4] {
                    assert_eq!(t.insert(row(key, key), &mut w), None);
                }
                assert_eq!(w.reset_stores, stop + count);
                assert_eq!(w.rebuilds, 0);
                assert_eq!((t.len, t.used, t.rows.len()), (6, 6, 8));
                assert_eq!(t.revision, initial.revision + 6);
            }
        }
    }
}

#[test]
fn singleton_insert_counts_reset_once_even_when_hash_fails() {
    for clear in [false, true] {
        for bucket in 0..8 {
            for used in 1..=6 {
                let mut t = Table::new(Policy::Singleton, 8);
                let mut setup = Work::default();
                for i in 0..used {
                    t.insert(row((bucket + i) % 8, i), &mut setup);
                }
                for i in 1..used {
                    let key = (bucket + i) % 8;
                    assert_eq!(t.erase(key, key.into()), Some(100 + i));
                }
                let before = t.revision;
                if clear {
                    t.clear();
                } else {
                    assert_eq!(t.erase(bucket, bucket.into()), Some(100));
                }
                assert_eq!((t.len, t.used, t.revision), (0, used as usize, before + 1));
                assert!(t.rows.iter().all(Option::is_none));
                let mut empty = t.clone();
                empty.clear();
                assert_eq!(empty.revision, t.revision + 1);

                let next = row(bucket, 42);
                let stores = if used == 1 { 1 } else { 8 };
                let mut direct = t.clone();
                let mut work = Work::default();
                assert_eq!(direct.insert(next, &mut work), None);
                assert_eq!(work.reset_stores, stores);
                assert_eq!(direct.revision, before + 2);
                assert!(direct.iter().eq([next]));

                let mut failed = Work::default();
                assert_eq!(t.try_insert(next, &mut failed, true), Err(()));
                assert_eq!((failed.reset_stores, failed.probes), (stores, 0));
                assert_eq!(
                    (t.len, t.used, t.capacity(), t.revision),
                    (0, 0, 6, before + 1)
                );
                assert!(t.positions.iter().all(|&p| p == 0));
                assert!(t.rows.iter().all(Option::is_none));
                let mut retry = Work::default();
                assert_eq!(t.insert(next, &mut retry), None);
                assert_eq!((retry.reset_stores, retry.probes), (0, 1));
                assert_eq!(t, direct);
            }
        }
    }
}

#[test]
fn clearing_only_the_last_bucket_can_overpromise_capacity() {
    let mut t = Table::new(Policy::Singleton, 8);
    let mut w = Work::default();
    t.insert(row(0, 0), &mut w);
    t.insert(row(1, 1), &mut w);
    t.erase(0, 0);
    t.erase(1, 1);
    assert_eq!((t.len, t.used), (0, 2));
    let mut broken = t.clone();
    broken.positions[broken.slots[0] as usize] = 0;
    broken.used = 0;
    // Reusing the uncounted tombstone understates used and overpromises capacity.
    broken.insert(row(0, 2), &mut w);
    t.insert(row(0, 2), &mut w);
    assert_eq!((broken.used, broken.capacity()), (0, 7));
    assert_eq!((t.used, t.capacity()), (1, 6));
}

#[test]
fn stale_in_range_position_is_not_a_row() {
    let mut t = Table::new(Policy::Backlink, 8);
    let mut w = Work::default();
    t.insert(row(2, 10), &mut w);
    t.clear();
    t.insert(row(5, 11), &mut w);
    // Dropping the back-check would classify bucket 2 as live again.
    assert_eq!(t.positions[2], 1);
    assert_eq!(t.slots[0], 5);
    assert!(t.rows[2].is_none());
    assert_eq!(t.state(2, &mut w), State::Empty);
    assert_eq!(t.lookup(2, 2, &mut w), None);
}

#[test]
fn sparse_cursor_repeats_a_key_when_reserve_changes_bucket_order() {
    for p in POLICIES {
        let mut t = Table::new(p, 8);
        let mut w = Work::default();
        t.insert(row(8, 0), &mut w);
        t.insert(row(1, 1), &mut w);
        let revision = t.revision;
        assert_eq!(t.rows[0], t.iter().next());
        assert_eq!(t.rows[0].unwrap().key, 8);
        assert!(t.reserve(5, 2, &mut w));
        assert_eq!((t.rows.len(), t.revision), (16, revision));
        // Neither a bucket offset nor a rank in the new sparse scan is stable.
        let sparse = || t.rows.iter().flatten().map(|r| r.key);
        assert!(t.rows[1..].iter().flatten().map(|r| r.key).eq([1, 8]));
        assert!(sparse().skip(1).eq([8]));
        assert!(t.iter().skip(1).map(|r| r.key).eq([1]));
    }
}

#[test]
fn reserve_compacts_before_five_inserts_that_miss_the_tombstone() {
    for p in POLICIES {
        let mut t = Table::new(p, 8);
        let mut work = Work::default();
        for k in [0, 1] {
            assert_eq!(t.insert(row(k, k), &mut work), None);
        }
        assert_eq!(t.erase(0, 0), Some(100));
        let mut unreserved = t.clone();
        let revision = t.revision;
        assert_eq!(work.rebuilds, 0);
        assert!(t.reserve(5, usize::MAX, &mut work));
        assert_eq!(work.rebuilds, 1);
        assert_eq!((t.rows.len(), t.used, t.revision), (8, 1, revision));

        // Measure actual rebuild entries, not reported capacity or final size.
        let mut inserts = Work::default();
        let mut control = Work::default();
        for k in 2..=6 {
            assert_eq!(t.insert(row(k, k), &mut inserts), None);
            assert_eq!(unreserved.insert(row(k, k), &mut control), None);
            assert_eq!(inserts.rebuilds, 0);
        }
        assert_eq!(control.rebuilds, 1);
        assert!(t.iter().eq((1..=6).map(|k| row(k, k))));
        assert!(t.iter().eq(unreserved.iter()));
    }
}

#[test]
fn rebuild_keeps_progress_and_stages_pending_insert_before_publication() {
    for p in POLICIES {
        let mut t = Table::new(p, 8);
        let mut work = Work::default();
        for key in 0..6 {
            t.insert(row(key, key), &mut work);
        }
        for key in [0, 1, 2] {
            t.erase(key, key.into());
        }
        let published = t.clone();
        let revision = t.revision;
        assert_eq!(t.capacity(), 3);
        assert!(!t.reserve(usize::MAX, 0, &mut work));
        assert_eq!(t, published);
        for budget in 0..=3 {
            assert!(!t.rebuild(8, Some(row(7, 7)), budget, &mut work));
            assert_eq!(t, published, "pending insert, budget {budget}");
        }
        let mut compact = t.clone();
        compact.insert(row(7, 7), &mut work);
        assert_eq!(
            (compact.rows.len(), compact.used, compact.revision),
            (8, 4, revision + 1)
        );
        for budget in 0..3 {
            assert!(!t.reserve(20, budget, &mut work));
            assert_eq!(t, published, "reserve, budget {budget}");
        }
        assert!(t.reserve(20, 3, &mut work));
        assert_eq!((t.rows.len(), t.used, t.revision), (32, 3, revision));
        assert!(t.iter().skip(1).eq(published.iter().skip(1)));
    }
}

#[test]
fn sparse_iteration_and_reset_are_different_costs() {
    for p in POLICIES {
        for used in [8, 3072] {
            let mut t = Table::new(p, 4096);
            let mut work = Work::default();
            for k in 0..used {
                t.insert(row(k, k), &mut work);
            }
            for k in 1..used {
                t.erase(k, k.into());
            }
            let mut dense_visits = 0;
            let dense: Vec<_> = t.iter_visiting_slots(|| dense_visits += 1).collect();
            let mut sparse_visits = 0;
            let sparse: Vec<_> = t
                .rows
                .iter()
                .inspect(|_| sparse_visits += 1)
                .flatten()
                .copied()
                .collect();
            assert_eq!(dense, sparse);
            assert_eq!((dense_visits, sparse_visits), (1, 4096));
            t.erase(0, 0);
            let mut reset = Work::default();
            t.insert(row(0, 1), &mut reset);
            assert_eq!(
                reset.reset_stores,
                match p {
                    Policy::Current | Policy::Singleton => 4096,
                    Policy::Touched => used as usize,
                    Policy::Backlink => 0,
                }
            );
            let mut hits = Work::default();
            for _ in 0..64 {
                assert!(t.lookup(0, 0, &mut hits).is_some());
            }
            assert_eq!(hits.probes, 64);
            assert_eq!(
                hits.backlink_reads,
                if p == Policy::Backlink { 64 } else { 0 }
            );
        }
    }
}

#[test]
fn nonempty_churn_pays_for_the_deleted_suffix_without_saving_a_reset() {
    for p in POLICIES {
        let mut t = Table::new(p, 256);
        let mut work = Work::default();
        t.insert(row(0, 0), &mut work);
        for k in 1..=64 {
            t.insert(row(k, k), &mut work);
            t.erase(k, k.into());
        }
        assert_eq!((t.len, t.used), (1, 65));
        assert_eq!(work.reset_stores, 0);
        assert_eq!(work.dead_moves, if p.tracks_deleted() { 63 } else { 0 });
    }
}
