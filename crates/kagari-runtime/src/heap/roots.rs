//! Stopped execution roots and external leases. Last-drop release can happen
//! off the heap thread.

use std::{
    ops::Range,
    sync::{Arc, Mutex, MutexGuard},
};

use super::{GcError, GcSlot};
#[cfg(feature = "gc-stats")]
use std::{cell::Cell, time::Duration};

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
        let mut pending = self.release.lock();
        debug_assert!(pending.len() < pending.capacity());
        pending.push(self.id);
    }
}

#[derive(Debug, Default)]
struct ReleaseQueue(Mutex<Vec<RootId>>);

impl ReleaseQueue {
    fn lock(&self) -> MutexGuard<'_, Vec<RootId>> {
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
    free: Option<usize>,
    release: Option<Arc<ReleaseQueue>>,
    leases: usize,
    // A live handle never changes target. A conservative interval of
    // insertions covers every new edge since the last successful trace.
    recent: Range<usize>,
}

impl RootSlab {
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
            let pending = release.lock();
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
            // The queue never shrinks. Only appending can increase the
            // number of live plus reusable slots. Reserve for all of them
            // so even simultaneous last drops cannot allocate.
            let mut pending = release.lock();
            let extra = leases - pending.len();
            pending
                .try_reserve(extra)
                .map_err(|_| GcError::AllocationFailure)?;
            let index = self.entries.len();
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
        for id in release.lock().drain(..) {
            let Some(entry) = self.entries.get_mut(id.index) else {
                continue;
            };
            if entry.generation != id.generation || !matches!(entry.state, State::Live(_)) {
                continue;
            }
            self.leases -= 1;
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

    pub(super) fn slots(&self, indices: Range<usize>) -> impl Iterator<Item = GcSlot> + '_ {
        // Released entries may form a long vacant suffix. The slab owns
        // the live count until the next registration or release drain.
        self.entries[indices]
            .iter()
            .filter_map(|entry| match entry.state {
                State::Live(slot) => Some(slot),
                State::Free(_) | State::Retired => None,
            })
            .take(self.leases)
    }
}
