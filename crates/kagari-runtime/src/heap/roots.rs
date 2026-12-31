//! Stopped execution roots and external leases. Last-drop release can happen
//! off the heap thread.

use std::{
    ops::Range,
    sync::{Arc, Mutex, MutexGuard},
};

use super::{GcError, GcSlot};
#[cfg(feature = "gc-stats")]
use std::{cell::Cell, time::Duration};

#[cfg(test)]
mod tests;

const SPAN: usize = 256;

#[cfg(feature = "gc-stats")]
#[derive(Clone, Copy, Default)]
pub(crate) struct MachineWalk {
    pub(crate) segments: usize,
    pub(crate) frames: usize,
    pub(crate) empty: usize,
    pub(crate) runs: usize,
    pub(super) elapsed: Duration,
}

#[cfg(feature = "gc-stats")]
thread_local! {
    // Aggregate repeated passes on this thread. Flush outside the GC timer.
    static WALK: Cell<MachineWalk> = Cell::default();
}

#[cfg(feature = "gc-stats")]
impl MachineWalk {
    pub(crate) fn finish(self, elapsed: Duration) {
        let mut total = WALK.get();
        total.segments += self.segments;
        total.frames += self.frames;
        total.empty += self.empty;
        total.runs += self.runs;
        total.elapsed += elapsed;
        WALK.set(total);
    }

    pub(super) fn take() -> Self {
        WALK.take()
    }
}

pub(crate) type RootVisitor<'a> = dyn FnMut(&[GcSlot]) -> Result<(), GcError> + 'a;

/// A synchronous execution loan, not a cursor. Restart at the first initialized
/// run on every visit, including verification and retries within the same poll.
/// Enumerate without allocating or reentering, and propagate visitor errors.
/// The heap adds its own scoped, static and external roots independently.
pub(crate) trait RootProvider {
    fn visit(&self, visitor: &mut RootVisitor<'_>) -> Result<(), GcError>;
}

impl<T: AsRef<[GcSlot]>> RootProvider for T {
    fn visit(&self, visitor: &mut RootVisitor<'_>) -> Result<(), GcError> {
        visitor(self.as_ref())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Root(Arc<Lease>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RootId {
    index: usize,
    generation: usize,
}

#[derive(Debug)]
struct Lease {
    id: RootId,
    release: Arc<ReleaseQueue>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(pending) = self.release.lock().as_mut() {
            debug_assert!(pending.len() < pending.capacity());
            pending.push(self.id);
        }
    }
}

#[derive(Debug)]
struct ReleaseQueue(Mutex<Option<Vec<RootId>>>);

impl Default for ReleaseQueue {
    fn default() -> Self {
        Self(Mutex::new(Some(Vec::new())))
    }
}

impl ReleaseQueue {
    fn lock(&self) -> MutexGuard<'_, Option<Vec<RootId>>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct Entry {
    generation: usize,
    state: State,
}

#[derive(Clone, Copy)]
enum State {
    Live(GcSlot),
    Free(Option<usize>),
    Retired,
}

/// Actor-local slab. The release queue identifies the owning slab across heap
/// drops; each registration also has a nonwrapping, per-entry generation.
#[derive(Default)]
pub(super) struct RootSlab {
    entries: Vec<Entry>,
    // Either a count for every span or empty for a linear walk. Only
    // publication and validated actor-local release can change a count.
    spans: Vec<u16>,
    #[cfg(test)]
    fail_span_growth: bool,
    free: Option<usize>,
    release: Option<Arc<ReleaseQueue>>,
    leases: usize,
    // A live handle never changes target. A conservative interval of
    // insertions covers every new edge since the last successful trace.
    recent: Range<usize>,
}

impl Drop for RootSlab {
    fn drop(&mut self) {
        // Stale handles keep the identity alive. A racing last drop
        // either queued while space was reserved or observes closure.
        if let Some(release) = &self.release {
            *release.lock() = None;
        }
    }
}

impl RootSlab {
    /// Only at a stopped Idle boundary with no retained Mark cursor.
    pub(super) fn reset_idle(&mut self) -> bool {
        self.drain_releases();
        if self.leases != 0 || !self.recent.is_empty() {
            return false;
        }
        *self = Self::default();
        true
    }

    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn live_handles(&self) -> impl Iterator<Item = (usize, usize, GcSlot)> + '_ {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match entry.state {
                State::Live(slot) => Some((index, entry.generation, slot)),
                State::Free(_) | State::Retired => None,
            })
    }

    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn check_handles(&self) {
        assert_eq!(self.leases, self.live_handles().count());
        if !self.spans.is_empty() {
            assert_eq!(self.spans.len(), self.entries.len().div_ceil(SPAN));
            for (&count, entries) in self.spans.iter().zip(self.entries.chunks(SPAN)) {
                let live = entries
                    .iter()
                    .filter(|e| matches!(e.state, State::Live(_)))
                    .count();
                assert_eq!(usize::from(count), live, "GC stress: stale root span");
            }
        }
        let mut free = self.free;
        let mut remaining = self.entries.len() - self.leases;
        while let Some(index) = free {
            let State::Free(next) = self.entries[index].state else {
                panic!("GC stress: invalid free root entry");
            };
            assert!(remaining > 0, "GC stress: cyclic free root list");
            remaining -= 1;
            free = next;
        }
        assert_eq!(
            remaining,
            self.entries
                .iter()
                .filter(|entry| matches!(entry.state, State::Retired))
                .count()
        );
        if let Some(release) = &self.release {
            let queue = release.lock();
            let pending = queue.as_ref().expect("open root slab");
            assert!(pending.capacity() >= self.entries.len() - remaining);
            for id in pending.iter() {
                let entry = &self.entries[id.index];
                assert_eq!(entry.generation, id.generation);
                assert!(matches!(entry.state, State::Live(_)));
            }
        }
    }

    pub(super) fn insert(&mut self, slot: GcSlot) -> Result<Root, GcError> {
        self.drain_releases();
        let leases = self
            .leases
            .checked_add(1)
            .ok_or(GcError::AllocationFailure)?;
        let release = self.release.get_or_insert_with(Arc::default);
        let id = if let Some(index) = self.free {
            let entry = &mut self.entries[index];
            let State::Free(next) = entry.state else {
                unreachable!("free root entry")
            };
            self.free = next;
            entry.state = State::Live(slot);
            RootId {
                index,
                generation: entry.generation,
            }
        } else {
            self.entries
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
            // The open queue never shrinks. Only appending can increase the
            // number of live plus reusable slots. Reserve for all of them
            // so even simultaneous last drops cannot allocate.
            let mut queue = release.lock();
            let pending = queue.as_mut().expect("open root slab");
            let extra = leases - pending.len();
            pending
                .try_reserve(extra)
                .map_err(|_| GcError::AllocationFailure)?;
            drop(queue);
            let index = self.entries.len();
            if index.is_multiple_of(SPAN) && self.spans.len() == index / SPAN {
                let additional = 1;
                #[cfg(test)]
                let additional = if self.fail_span_growth {
                    usize::MAX
                } else {
                    additional
                };
                if self.spans.try_reserve(additional).is_ok() {
                    self.spans.push(0);
                } else {
                    // Never rebuild a partial summary after a failed growth.
                    self.spans = Vec::new();
                }
            }
            self.entries.push(Entry {
                generation: 0,
                state: State::Live(slot),
            });
            RootId {
                index,
                generation: 0,
            }
        };
        self.leases = leases;
        if !self.spans.is_empty() {
            self.spans[id.index / SPAN] += 1;
        }
        let end = id.index + 1;
        if self.recent.is_empty() {
            self.recent = id.index..end;
        } else {
            self.recent.start = self.recent.start.min(id.index);
            self.recent.end = self.recent.end.max(end);
        }
        Ok(Root(Arc::new(Lease {
            id,
            release: Arc::clone(release),
        })))
    }

    pub(super) fn drain_releases(&mut self) {
        let Some(release) = &self.release else { return };
        let mut queue = release.lock();
        for id in queue.as_mut().expect("open root slab").drain(..) {
            let Some(entry) = self.entries.get_mut(id.index) else {
                continue;
            };
            if entry.generation != id.generation || !matches!(entry.state, State::Live(_)) {
                continue;
            }
            self.leases -= 1;
            if !self.spans.is_empty() {
                self.spans[id.index / SPAN] -= 1;
            }
            if let Some(next_generation) = entry.generation.checked_add(1) {
                entry.generation = next_generation;
                entry.state = State::Free(self.free);
                self.free = Some(id.index);
            } else {
                entry.state = State::Retired;
            }
        }
    }

    pub(super) fn resolve(&self, root: &Root) -> Result<GcSlot, GcError> {
        if !self
            .release
            .as_ref()
            .is_some_and(|release| Arc::ptr_eq(release, &root.0.release))
        {
            return Err(GcError::InvalidSlot);
        }
        let id = root.0.id;
        match self.entries.get(id.index) {
            Some(Entry {
                generation,
                state: State::Live(slot),
            }) if *generation == id.generation => Ok(*slot),
            _ => Err(GcError::InvalidSlot),
        }
    }

    pub(super) fn committed(&mut self) {
        self.recent = 0..0;
    }

    pub(super) fn recent(&self) -> Range<usize> {
        self.recent.clone()
    }

    pub(super) fn extent(&self) -> Range<usize> {
        0..if self.leases == 0 {
            0
        } else {
            self.entries.len()
        }
    }

    /// Return unused work for the old edge walk. Only the physical range
    /// survives a poll. Even holes in an occupied span consume one unit.
    pub(super) fn scan(
        &self,
        indices: &mut Range<usize>,
        budget: Option<usize>,
        mut visit: impl FnMut(GcSlot) -> Result<(), GcError>,
    ) -> Result<Option<usize>, GcError> {
        let mut work = budget.unwrap_or(usize::MAX);
        let mut remaining = self.leases;
        let sparse = !self.spans.is_empty() && remaining < self.entries.len();
        while remaining != 0 && work != 0 && indices.start < indices.end {
            let mut width = indices.len();
            // With one unit left, inspect a position directly. Probing an
            // occupied span instead could stall at the same cursor forever.
            if sparse && work > 1 && width > 1 {
                width = width.min(SPAN - indices.start % SPAN);
                work -= 1;
                if self.spans[indices.start / SPAN] == 0 {
                    indices.start += width;
                    continue;
                }
            }
            width = width.min(work);
            let end = indices.start + width;
            for entry in &self.entries[indices.start..end] {
                work -= 1;
                if let State::Live(slot) = entry.state {
                    visit(slot)?;
                    remaining -= 1;
                    if remaining == 0 {
                        break;
                    }
                }
            }
            indices.start = end;
        }
        if remaining == 0 {
            indices.start = indices.end;
        }
        Ok(budget.map(|_| work))
    }
}
