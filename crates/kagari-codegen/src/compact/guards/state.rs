//! A bounded difference domain. A scalar ID denotes its mathematical
//! value. An indexed root ID denotes its immutable length, never a pointer.
//! Eviction forgets evidence and can only leave more checks in place.
use super::{Budget, Error, Interval, Tag};
use std::collections::BTreeMap;

/// After widening starts, only feedback can cause unbounded growth.
/// A forward input still supplies a finite bound, but must not
/// reconstruct constraints already discarded at this entry.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Merge {
    Join,
    Widen,
    ForwardAfterWidening,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct State {
    limit: usize,
    spans: Vec<(u32, Interval)>,
    // (x,y,c) means x <= y + c. Later constraints tend to be local.
    links: Vec<(u32, u32, i128)>,
    tags: Vec<(u32, Tag)>,
}

impl State {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            spans: Vec::new(),
            links: Vec::new(),
            tags: Vec::new(),
        }
    }

    pub fn charge(&self, budget: &mut Budget) -> Result<(), Error> {
        let n = 1 + self.links.len() + self.spans.len() + self.tags.len();
        budget.spend(n, n * 48)
    }

    pub fn span(&self, id: u32) -> Interval {
        self.spans
            .iter()
            .rev()
            .find(|(v, _)| *v == id)
            .map_or(Interval::UNKNOWN, |&(_, r)| r)
    }

    pub fn tag(&self, id: u32) -> Option<Tag> {
        self.tags.iter().find(|(v, _)| *v == id).map(|&(_, t)| t)
    }

    pub fn select(&mut self, id: u32, tag: Tag) {
        self.tags.retain(|&(v, _)| v != id);
        if self.tags.len() == self.limit {
            self.tags.remove(0);
        }
        self.tags.push((id, tag));
    }

    pub fn forget(&mut self, id: u32) {
        self.spans.retain(|&(v, _)| v != id);
        self.tags.retain(|&(v, _)| v != id);
        self.links.retain(|&(a, b, _)| a != id && b != id);
    }

    pub fn restrict(&mut self, id: u32, span: Interval) {
        let value = self.span(id).restrict(span);
        if value == Interval::UNKNOWN {
            return;
        }
        self.spans.retain(|&(v, _)| v != id);
        if self.spans.len() == self.limit {
            self.spans.remove(0);
        }
        self.spans.push((id, value));
    }

    pub fn difference(&self, a: u32, b: u32) -> i128 {
        if a == b {
            return 0;
        }
        let upper = self.span(a).hi - self.span(b).lo;
        self.links
            .iter()
            .find(|(x, y, _)| (*x, *y) == (a, b))
            .map_or(upper, |&(_, _, c)| upper.min(c))
    }

    fn tighten(&mut self, x: u32, y: u32, c: i128) {
        let a = self.span(x);
        let b = self.span(y);
        let hi = b.hi.saturating_add(c);
        let lo = a.lo.saturating_sub(c);
        if a.lo <= hi && hi < a.hi {
            self.restrict(x, Interval { hi, ..a });
        }
        if b.lo < lo && lo <= b.hi {
            self.restrict(y, Interval { lo, ..b });
        }
    }

    fn insert(&mut self, x: u32, y: u32, c: i128) {
        // A feasible difference of two machine integers fits in 65
        // signed magnitude bits. Drop absurd bounds from impossible paths.
        if x == y || c.unsigned_abs() > 1 << 65 {
            return;
        }
        if let Some((_, _, d)) = self.links.iter_mut().find(|(a, b, _)| (*a, *b) == (x, y)) {
            *d = (*d).min(c);
        } else {
            if self.links.len() == 2 * self.limit {
                self.links.remove(0);
            }
            self.links.push((x, y, c));
        }
        self.tighten(x, y, c);
    }

    /// Include transitive predecessors and successors of the new fact.
    /// A full all-pairs closure is unnecessary and can exceed the budget.
    pub fn assume(&mut self, x: u32, y: u32, c: i128) {
        let extra: Vec<_> = self
            .links
            .iter()
            .filter_map(|&(a, b, d)| {
                let k = c.checked_add(d)?;
                if b == x {
                    Some((a, y, k))
                } else if a == y {
                    Some((x, b, k))
                } else {
                    None
                }
            })
            .collect();
        for (a, b, d) in extra {
            self.insert(a, b, d);
        }
        self.insert(x, y, c);
    }

    pub fn equal(&mut self, dst: u32, src: u32, delta: i128) {
        self.assume(dst, src, delta);
        self.assume(src, dst, -delta);
    }

    /// Apply all argument renamings simultaneously. Old parameters are
    /// killed even when their ID also occurs in a different input column.
    pub fn rename(
        &mut self,
        columns: impl Iterator<Item = (u32, u32)>,
        budget: &mut Budget,
    ) -> Result<(), Error> {
        let mut sources = BTreeMap::<u32, Vec<u32>>::new();
        let mut killed = BTreeMap::new();
        self.charge(budget)?;
        let old = self.clone();
        for (dst, src) in columns {
            budget.spend(1, 64)?;
            self.forget(dst);
            killed.insert(dst, ());
            sources.entry(src).or_default().push(dst);
            self.restrict(dst, old.span(src));
            if let Some(tag) = old.tag(src) {
                self.select(dst, tag);
            }
        }
        let names = |id: u32| {
            (!killed.contains_key(&id))
                .then_some(id)
                .into_iter()
                .chain(sources.get(&id).into_iter().flatten().copied())
        };
        for &(a, b, c) in &old.links {
            if !sources.contains_key(&a) && !sources.contains_key(&b) {
                continue;
            }
            for x in names(a) {
                for y in names(b) {
                    budget.spend(1, 0)?;
                    self.insert(x, y, c);
                }
            }
        }
        // Preserve equality with unchanged outer values. Two columns
        // initialized from one seed may evolve independently on a latch.
        for (&src, dests) in &sources {
            if !killed.contains_key(&src) {
                for &dst in dests {
                    self.insert(dst, src, 0);
                    self.insert(src, dst, 0);
                }
            }
        }
        Ok(())
    }

    /// Join over all feasible visits. At a widening point only keep
    /// stable bounds. Rebuilding dropped links from other bounds or
    /// tightening here can make equivalent constraints alternate forever.
    /// Recover implied bounds in the separate narrowing pass.
    pub fn join(&mut self, other: &Self, mode: Merge) -> bool {
        let widen = mode == Merge::Widen;
        let old = self.clone();
        self.spans.retain_mut(|(v, r)| {
            let mut next = r.union(other.span(*v));
            if widen {
                if next.lo < r.lo {
                    next.lo = Interval::UNKNOWN.lo;
                }
                if next.hi > r.hi {
                    next.hi = Interval::UNKNOWN.hi;
                }
            }
            *r = next;
            next != Interval::UNKNOWN
        });
        self.tags.retain(|&(v, t)| other.tag(v) == Some(t));
        self.links.retain_mut(|(x, y, c)| {
            let upper = other.difference(*x, *y);
            if upper > *c && widen {
                return false;
            }
            *c = (*c).max(upper);
            true
        });
        if mode != Merge::Join {
            return *self != old;
        }
        // One edge can prove x <= y entirely from constants, e.g. an
        // empty scan starts at zero and every array has nonnegative size.
        for &(x, y, c) in &other.links {
            if self.links.len() < 2 * self.limit
                && old.difference(x, y) <= c
                && !old.links.iter().any(|&(a, b, _)| (a, b) == (x, y))
            {
                self.links.push((x, y, c));
            }
        }
        for i in 0..self.links.len() {
            let (x, y, c) = self.links[i];
            self.tighten(x, y, c);
        }
        *self != old
    }
}
