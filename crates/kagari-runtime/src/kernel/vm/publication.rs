use std::{
    collections::{BTreeMap, VecDeque},
    mem,
    sync::{Arc, Mutex},
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::program::CompactProgram;

use crate::kernel::{
    code::{LinkError, ProgramImage},
    heap::GcHeap,
};

use super::{Fault, statics::StaticCells};

/// Publication and the history needed by subscribed actors are one transaction.
/// Execution takes one snapshot and does not lock the coordinator at call sites.
pub(in crate::kernel) struct SharedProgram(Mutex<Publication>);

struct Publication {
    current: Arc<ProgramImage>,
    subscribers: BTreeMap<u64, usize>,
    introduced: VecDeque<Introduction>,
}

struct Introduction {
    first: usize,
    image: Arc<ProgramImage>,
}

impl SharedProgram {
    pub(in crate::kernel) fn new(image: Arc<ProgramImage>) -> Self {
        Self(Mutex::new(Publication {
            current: image,
            subscribers: BTreeMap::new(),
            introduced: VecDeque::new(),
        }))
    }

    pub(in crate::kernel) fn snapshot(&self) -> Arc<ProgramImage> {
        self.0
            .lock()
            .expect("compact publication lock poisoned")
            .current
            .clone()
    }

    /// Snapshot before asking the caller to prepare a draft. Compilation,
    /// independent verification and linking run outside the publication lock.
    pub(in crate::kernel) fn prepare(
        &self,
        cancel: &CancellationToken,
        build: impl FnOnce(&ProgramImage) -> Result<CompactProgram, LinkError>,
    ) -> Result<Arc<ProgramImage>, LinkError> {
        self.snapshot().prepare_successor(cancel, build)
    }

    pub(in crate::kernel) fn publish(&self, candidate: Arc<ProgramImage>) -> Result<(), Fault> {
        let mut state = self.0.lock().expect("compact publication lock poisoned");
        if !candidate.is_successor_of(&state.current) {
            return Err(Fault::StaleImage);
        }
        let first = state.current.static_bindings().len();
        if !state.subscribers.is_empty() && first < candidate.static_bindings().len() {
            state
                .introduced
                .try_reserve(1)
                .map_err(|_| Fault::AllocationFailure)?;
            state.introduced.push_back(Introduction {
                first,
                image: candidate.clone(),
            });
        }
        let previous = mem::replace(&mut state.current, candidate);
        drop(state);
        drop(previous);
        Ok(())
    }

    pub(super) fn subscribe(self: &Arc<Self>) -> (Arc<ProgramImage>, Subscription) {
        let mut state = self.0.lock().expect("compact publication lock poisoned");
        let image = state.current.clone();
        let epoch = image.epoch();
        *state.subscribers.entry(epoch).or_default() += 1;
        (
            image,
            Subscription {
                shared: self.clone(),
                epoch,
            },
        )
    }
}

/// Non-cloneable registration of one actor's adopted epoch, not an image lease.
pub(super) struct Subscription {
    shared: Arc<SharedProgram>,
    epoch: u64,
}

impl Subscription {
    pub(super) fn advance(
        &mut self,
        cells: &mut StaticCells,
        heap: &mut GcHeap,
    ) -> Result<Arc<ProgramImage>, Fault> {
        let mut state = self
            .shared
            .0
            .lock()
            .expect("compact publication lock poisoned");
        let next = state.current.clone();
        let epoch = next.epoch();
        if epoch == self.epoch {
            return Ok(next);
        }
        let count = next.static_bindings().len();
        // No subscriber moves until all newly introduced cells can be installed.
        cells.prepare(heap, count)?;
        for entry in &state.introduced {
            if entry.image.epoch() > self.epoch {
                assert_eq!(
                    cells.len(),
                    entry.first,
                    "subscriber's introduction history"
                );
                cells.append(&entry.image);
            }
        }
        assert_eq!(cells.len(), count);
        *state.subscribers.entry(epoch).or_default() += 1;
        state.depart(self.epoch);
        self.epoch = epoch;
        Ok(next)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // No user callbacks execute under this lock.
        let mut state = self
            .shared
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.depart(self.epoch);
    }
}

impl Publication {
    fn depart(&mut self, epoch: u64) {
        let watchers = self
            .subscribers
            .get_mut(&epoch)
            .expect("live compact subscriber");
        *watchers -= 1;
        if *watchers == 0 {
            self.subscribers.remove(&epoch);
        }
        let oldest = self.subscribers.first_key_value().map(|(&epoch, _)| epoch);
        while self
            .introduced
            .front()
            .is_some_and(|entry| oldest.is_none_or(|epoch| entry.image.epoch() <= epoch))
        {
            self.introduced.pop_front();
        }
    }
}
