use std::{
    collections::{BTreeMap, VecDeque},
    mem,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

#[cfg(test)]
use std::sync::Weak;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::CompactProgram;
#[cfg(test)]
use kagari_exec::exec_types::ConcreteFunctionIdentity;

use crate::{
    code::{BodyIndex, CodeLease, LinkError, NamedEntry, ProgramImage, StagedProgram},
    heap::GcHeap,
};

use super::{Fault, statics::StaticCells};

/// Execution captures one committed view and never locks at call sites.
pub(crate) struct SharedProgram {
    published_epoch: AtomicU64,
    publication: Mutex<Publication>,
}

struct Publication {
    current: StagedProgram,
    subscribers: BTreeMap<u64, usize>,
    introduced: VecDeque<Arc<Introduction>>,
}

struct Introduction {
    first_slot: usize,
    lease: Arc<CodeLease>,
    initializers: Box<[BodyIndex]>,
    #[cfg(test)]
    retirement_probe: Option<Weak<SharedProgram>>,
}

#[cfg(test)]
impl Drop for Introduction {
    fn drop(&mut self) {
        if let Some(shared) = self.retirement_probe.as_ref().and_then(Weak::upgrade) {
            assert!(
                shared.publication.try_lock().is_ok(),
                "retired batch dropped under the publication lock"
            );
        }
    }
}

impl SharedProgram {
    pub(crate) fn new(current: StagedProgram) -> Self {
        Self {
            published_epoch: AtomicU64::new(current.image.epoch()),
            publication: Mutex::new(Publication {
                current,
                subscribers: BTreeMap::new(),
                introduced: VecDeque::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Publication> {
        self.publication
            .lock()
            .expect("compact publication lock poisoned")
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> Arc<ProgramImage> {
        self.lock().current.image.clone()
    }

    /// Capture code and its verified publication facts in the same committed epoch.
    pub(crate) fn committed(&self) -> StagedProgram {
        self.lock().current.clone()
    }

    #[cfg(test)]
    pub(crate) fn bind_named(&self, identity: &ConcreteFunctionIdentity) -> Option<NamedEntry> {
        self.lock().current.bind_named(identity)
    }

    /// Name lookup and the returned image refer to the same committed epoch.
    pub(crate) fn bind_export(&self, path: &str) -> Option<(NamedEntry, Arc<ProgramImage>)> {
        let state = self.lock();
        Some((
            state.current.bind_export(path)?,
            state.current.image.clone(),
        ))
    }

    /// Take both halves of the exact base before calling out to the builder.
    pub(crate) fn prepare(
        &self,
        cancel: &CancellationToken,
        build: impl FnOnce(&ProgramImage) -> Result<CompactProgram, LinkError>,
    ) -> Result<StagedProgram, LinkError> {
        self.committed().prepare_successor(cancel, build)
    }

    pub(crate) fn publish(&self, candidate: StagedProgram) -> Result<(), Fault> {
        let (first_slot, suffix) = candidate.introduced_statics();
        let introduction = if suffix.is_empty() {
            None
        } else {
            let mut initializers = Vec::new();
            initializers
                .try_reserve_exact(suffix.len())
                .map_err(|_| Fault::AllocationFailure)?;
            initializers.extend(suffix.iter().map(|binding| binding.initializer));
            Some(Arc::new(Introduction {
                first_slot,
                lease: candidate.image.code.clone(),
                initializers: initializers.into_boxed_slice(),
                #[cfg(test)]
                retirement_probe: None,
            }))
        };
        let mut state = self.lock();
        if candidate.base_image_id() != Some(state.current.image.image_id()) {
            return Err(Fault::StaleImage);
        }
        if let Some(introduction) = introduction
            .as_ref()
            .filter(|_| !state.subscribers.is_empty())
        {
            state
                .introduced
                .try_reserve(1)
                .map_err(|_| Fault::AllocationFailure)?;
            state.introduced.push_back(introduction.clone());
        }
        let previous = mem::replace(&mut state.current, candidate);
        // Publish after committing the image and history, and before another
        // writer can advance the epoch. Readers with a matching epoch already
        // own their image and do not access Publication.
        self.published_epoch
            .store(state.current.image.epoch(), Ordering::Release);
        drop(state);
        drop(previous);
        Ok(())
    }

    pub(super) fn subscribe(self: &Arc<Self>) -> (Arc<ProgramImage>, Subscription) {
        let mut state = self.lock();
        let image = state.current.image.clone();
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

/// One actor's adopted epoch. Registration pins history, not the active image.
pub(super) struct Subscription {
    shared: Arc<SharedProgram>,
    epoch: u64,
}

struct Adoption {
    image: Arc<ProgramImage>,
    introduced: Vec<Arc<Introduction>>,
}

impl Subscription {
    /// Whether the actor can keep its already owned image on entry.
    pub(super) fn is_current(&self) -> bool {
        self.shared.published_epoch.load(Ordering::Acquire) == self.epoch
    }

    pub(super) fn advance(
        &mut self,
        active: &Arc<ProgramImage>,
        cells: &mut StaticCells,
        heap: &mut GcHeap,
    ) -> Result<Arc<ProgramImage>, Fault> {
        let captured = self.capture()?;
        cells.reserve(heap, captured.image.static_bindings().len())?;
        Ok(self.commit(captured, active, cells, heap))
    }

    fn capture(&self) -> Result<Adoption, Fault> {
        let mut introduced = Vec::new();
        let state = self.shared.lock();
        let image = state.current.image.clone();
        // The old registration remains live throughout reserve. The history
        // entries are immutable batches; never copy their body slices here.
        for entry in state
            .introduced
            .iter()
            .rev()
            .take_while(|entry| entry.lease.epoch() > self.epoch)
        {
            introduced
                .try_reserve(1)
                .map_err(|_| Fault::AllocationFailure)?;
            introduced.push(entry.clone());
        }
        drop(state);
        Ok(Adoption { image, introduced })
    }

    fn commit(
        &mut self,
        captured: Adoption,
        active: &Arc<ProgramImage>,
        cells: &mut StaticCells,
        heap: &mut GcHeap,
    ) -> Arc<ProgramImage> {
        let epoch = captured.image.epoch();
        let retired = if epoch != self.epoch {
            let mut state = self.shared.lock();
            *state.subscribers.entry(epoch).or_default() += 1;
            let retired = state.depart(self.epoch);
            self.epoch = epoch;
            retired
        } else {
            Vec::new()
        };
        // Only the captured epoch is adopted, even if a publisher won during
        // reserve. Capacity is committed now; this actor cannot reenter here.
        cells.append_initial(active);
        for entry in captured.introduced.into_iter().rev() {
            cells.append(
                entry.first_slot,
                &entry.lease,
                entry.initializers.iter().copied(),
            );
        }
        cells.commit_roots(heap, captured.image.static_bindings().len());
        drop(retired);
        captured.image
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let retired = self.shared.lock().depart(self.epoch);
        drop(retired);
    }
}

impl Publication {
    fn depart(&mut self, epoch: u64) -> Vec<Arc<Introduction>> {
        let watchers = self
            .subscribers
            .get_mut(&epoch)
            .expect("live compact subscriber");
        *watchers -= 1;
        if *watchers == 0 {
            self.subscribers.remove(&epoch);
        }
        let oldest = self.subscribers.first_key_value().map(|(&epoch, _)| epoch);
        let mut retired = Vec::new();
        while self
            .introduced
            .front()
            .is_some_and(|entry| oldest.is_none_or(|epoch| entry.lease.epoch() <= epoch))
        {
            retired.push(self.introduced.pop_front().expect("checked introduction"));
        }
        retired
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, thread};

    use kagari_base::cancellation::CancellationToken;

    use crate::{
        code::{
            StagedProgram,
            tests::{authored, verify},
        },
        vm::{Fault, RuntimeLimits, Value, Vm},
    };

    use super::SharedProgram;

    const SOURCE: &str = include_str!("../../tests/fixtures/compact-kernel-static-reload.kgr");
    const URI: &str = "compact-kernel-static-reload.kgr";

    #[test]
    fn reserve_failure_leaves_the_actor_unadopted_and_retry_commits_only_its_snapshot() {
        let cancel = CancellationToken::default();
        let (initial, _) = SOURCE.split_once("// Introduced in B.").unwrap();
        let a = StagedProgram::link(verify(authored(URI, initial, &cancel)), &cancel).unwrap();
        let shared = Arc::new(SharedProgram::new(a));
        let a = shared.snapshot();
        let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
        let draft = authored(URI, SOURCE, &cancel);
        let read = draft
            .functions
            .iter()
            .find(|body| body.identity.declaration.name() == Some("read_count"))
            .unwrap()
            .identity
            .clone();
        let b = shared.prepare(&cancel, |_| Ok(draft)).unwrap();
        let b_epoch = b.image.epoch();
        shared.publish(b).unwrap();
        let read = shared.bind_named(&read).unwrap();
        let introduction = {
            let mut state = shared.lock();
            let batch = state.introduced.front_mut().unwrap();
            Arc::get_mut(batch).unwrap().retirement_probe = Some(Arc::downgrade(&shared));
            Arc::downgrade(batch)
        };

        let cancelled = CancellationToken::default();
        cancelled.cancel();
        assert!(
            matches!(vm.run_named(&read, &[], &cancelled), Err(error) if matches!(error.fault, Fault::Cancelled))
        );
        assert!(Arc::ptr_eq(&vm.active, &a));
        assert_eq!(vm.statics.len(), 0);

        vm.statics.fail_root_reserve = true;
        assert!(matches!(vm.adopt(), Err(Fault::AllocationFailure)));
        vm.statics.fail_root_reserve = false;
        assert!(Arc::ptr_eq(&vm.active, &a));
        assert_eq!(vm.statics.len(), 0);
        vm.heap.reserve_static_roots(0).unwrap(); // Also asserts no visible roots.
        assert_eq!(vm.subscription.as_ref().unwrap().epoch, a.epoch());
        assert!(introduction.upgrade().is_some());

        let subscription = vm.subscription.as_mut().unwrap();
        let captured = subscription.capture().unwrap();
        let count = captured.image.static_bindings().len();
        thread::scope(|scope| {
            let c = shared
                .prepare(&cancel, |_| {
                    Ok(authored(URI, &SOURCE.replace("    10", "    30"), &cancel))
                })
                .unwrap();
            scope.spawn(|| shared.publish(c)).join().unwrap().unwrap();
        });
        let c = shared.snapshot();
        assert_eq!(c.epoch(), b_epoch + 1);
        vm.statics.reserve(&mut vm.heap, count).unwrap();
        vm.active = subscription.commit(captured, &vm.active, &mut vm.statics, &mut vm.heap);
        assert_eq!(vm.active.epoch(), b_epoch);
        assert_eq!(subscription.epoch, b_epoch);
        assert_eq!(vm.statics.len(), count);
        assert!(
            introduction.upgrade().is_none(),
            "the recipe owns the lease, not the history batch"
        );

        assert!(matches!(
            vm.run_named(&read, &[], &cancel),
            Ok(Value::Scalar(31))
        ));
        assert!(Arc::ptr_eq(&vm.active, &c));

        // A new actor can already own the current image without having any
        // static recipes or roots yet. The matching-epoch path must install
        // them, and a failed first reservation must be retryable.
        let mut late = Vm::actor(shared, RuntimeLimits::default());
        assert!(late.subscription.as_ref().unwrap().is_current());
        late.statics.fail_root_reserve = true;
        assert!(matches!(late.adopt(), Err(Fault::AllocationFailure)));
        assert_eq!(late.statics.len(), 0);
        late.statics.fail_root_reserve = false;
        assert!(matches!(
            late.run_named(&read, &[], &cancel),
            Ok(Value::Scalar(31))
        ));
        assert!(Arc::ptr_eq(&late.active, &c));
    }
}
