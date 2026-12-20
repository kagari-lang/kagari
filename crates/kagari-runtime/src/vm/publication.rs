//! An actor owns its adopted root. Publication only keeps the current one.

use std::{
    mem,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

use kagari_base::cancellation::CancellationToken;
#[cfg(test)]
use kagari_exec::exec_types::ConcreteFunctionIdentity;

use crate::{
    code::{NamedEntry, ProgramImage, StagedProgram},
    compact::jit::tier::Commit,
};

use super::Fault;

/// Execution captures one committed view and never locks at call sites.
pub(crate) struct SharedProgram {
    published_epoch: AtomicU64,
    publication: Mutex<StagedProgram>,
}

impl SharedProgram {
    pub(crate) fn new(current: StagedProgram) -> Self {
        Self {
            published_epoch: AtomicU64::new(current.image.epoch()),
            publication: Mutex::new(current),
        }
    }

    fn lock(&self) -> MutexGuard<'_, StagedProgram> {
        self.publication
            .lock()
            .expect("compact publication lock poisoned")
    }

    pub(crate) fn snapshot(&self) -> Arc<ProgramImage> {
        Arc::clone(&self.lock().image)
    }

    /// A matching epoch needs neither a lock nor an extra reference. On a
    /// mismatch the root captured under the lock also fixes the static prefix.
    pub(super) fn changed(&self, active: &ProgramImage) -> Option<Arc<ProgramImage>> {
        (self.published_epoch.load(Ordering::Acquire) != active.epoch()).then(|| self.snapshot())
    }

    /// Capture code and its verified publication facts in the same committed epoch.
    pub(crate) fn committed(&self) -> StagedProgram {
        self.lock().clone()
    }

    #[cfg(test)]
    pub(crate) fn bind_named(&self, identity: &ConcreteFunctionIdentity) -> Option<NamedEntry> {
        self.lock().bind_named(identity)
    }

    /// Name lookup and the returned image refer to the same committed epoch.
    pub(crate) fn bind_export(&self, path: &str) -> Option<(NamedEntry, Arc<ProgramImage>)> {
        let current = self.lock();
        Some((current.bind_export(path)?, Arc::clone(&current.image)))
    }

    #[cfg(test)]
    pub(crate) fn publish(&self, candidate: StagedProgram) -> Result<(), Fault> {
        self.publish_checked(candidate, &CancellationToken::default())
    }

    pub(crate) fn publish_checked(
        &self,
        candidate: StagedProgram,
        cancel: &CancellationToken,
    ) -> Result<(), Fault> {
        let draft = candidate.image.clone();
        let backend = if let Some(next) = draft.code.compiled().backend() {
            let base = self.snapshot();
            if candidate.base_image_id() != Some(base.image_id()) {
                return Err(Fault::StaleImage);
            }
            match base.code.compiled().backend() {
                Some(prior) => next.stage(prior, cancel).map_err(|_| Fault::Cancelled)?,
                None => None,
            }
        } else {
            None
        };
        self.commit(candidate, backend, cancel)
    }

    // Native pages are still private. Recheck the semantic predecessor
    // and cancellation together before either destination can change.
    fn commit(
        &self,
        candidate: StagedProgram,
        mut backend: Option<Commit<'_>>,
        cancel: &CancellationToken,
    ) -> Result<(), Fault> {
        let mut current = self.lock();
        if candidate.base_image_id() != Some(current.image.image_id()) {
            return Err(Fault::StaleImage);
        }
        cancel.check().map_err(|_| Fault::Cancelled)?;
        if let Some(change) = &mut backend {
            change.switch();
        }
        let previous = mem::replace(&mut *current, candidate);
        // Publish before another writer can advance the epoch. Retire the
        // previous root only after releasing the publication lock.
        self.published_epoch
            .store(current.image.epoch(), Ordering::Release);
        drop(current);
        if let Some(change) = backend {
            change.finish();
        }
        drop(previous);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, thread};

    use kagari_base::cancellation::CancellationToken;

    use crate::{
        code::{
            ProgramImage, StagedProgram,
            compiled::CompiledCode,
            tests::{authored, projection::ProjectionOnly, verify},
        },
        compact::jit::JitPreparationConfig,
        vm::{Fault, RuntimeLimits, Value, Vm},
    };

    use super::SharedProgram;
    use crate::code::tests::patch;

    const SOURCE: &str = include_str!("../../tests/fixtures/compact-kernel-static-reload.kgr");
    const URI: &str = "compact-kernel-static-reload.kgr";

    fn captures(image: &ProgramImage) -> usize {
        let CompiledCode::Tiered(tier) = image.code.compiled() else {
            panic!("expected a tiered root")
        };
        tier.capture_count()
    }

    /// Reading the last root proves the lower bound. The heap's reservation
    /// precondition separately asserts that the root count does not exceed it.
    fn cold_prefix(vm: &mut Vm, count: usize) {
        assert_eq!(vm.statics.len(), count);
        vm.heap.reserve_static_roots(count).unwrap();
        if let Some(last) = count.checked_sub(1) {
            assert!(vm.heap.static_root(last as u32).is_null());
        }
    }

    #[test]
    fn reserve_failure_leaves_the_actor_unadopted_and_retry_commits_only_its_snapshot() {
        let cancel = CancellationToken::default();
        let (initial, _) = SOURCE.split_once("// Introduced in B.").unwrap();
        let mut config = JitPreparationConfig::eager(Arc::new(ProjectionOnly::default()), false);
        config.enable_tiering().unwrap();
        let a = StagedProgram::link_initial(
            verify(authored(URI, initial, &cancel)),
            Default::default(),
            &config,
            &cancel,
        )
        .unwrap();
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
        let b = patch::edit(&shared.committed(), URI, initial, SOURCE, &cancel);
        let staged = b.image.code.compiled().backend().unwrap();
        let prior = a.code.compiled().backend().unwrap();
        let interrupted = CancellationToken::default();
        let prepared = staged.stage(prior, &interrupted).unwrap().unwrap();
        interrupted.cancel();
        assert!(matches!(
            shared.commit(b.clone(), Some(prepared), &interrupted),
            Err(Fault::Cancelled)
        ));
        assert!(Arc::ptr_eq(&a, &shared.snapshot()));
        assert!(shared.changed(&a).is_none());
        assert!(shared.bind_named(&read).is_none());
        assert_eq!(captures(&a), 0);
        cold_prefix(&mut vm, 0);
        // A second stage must still find the original worker destination.
        drop(
            staged
                .stage(prior, &cancel)
                .unwrap()
                .expect("still current"),
        );
        let b = {
            let image = Arc::clone(&b.image);
            shared.publish(b).unwrap();
            image
        };
        let read = shared.bind_named(&read).unwrap();
        assert_eq!(b.static_count(), 1);

        let cancelled = CancellationToken::default();
        cancelled.cancel();
        assert!(
            matches!(vm.run_named(&read, &[], &cancelled), Err(error) if matches!(error.fault, Fault::Cancelled))
        );
        assert!(Arc::ptr_eq(&vm.active, &a));
        cold_prefix(&mut vm, 0);

        vm.statics.fail_root_reserve = true;
        assert!(matches!(vm.adopt(), Err(Fault::AllocationFailure)));
        vm.statics.fail_root_reserve = false;
        assert!(Arc::ptr_eq(&vm.active, &a));
        cold_prefix(&mut vm, 0);

        assert_eq!(captures(&b), 0);
        // Force a second publication between capture and suffix reservation.
        // Its extra slot must not leak into the captured view.
        let captured = shared.changed(&vm.active).unwrap();
        let source = format!(
            "{}\nstatic val LATER: i32 = 7;\npub fn later() -> i32 {{ LATER }}\n",
            SOURCE.replace("    10", "    30")
        );
        let c = patch::edit(&shared.committed(), URI, SOURCE, &source, &cancel);
        thread::scope(|scope| {
            scope.spawn(|| shared.publish(c)).join().unwrap().unwrap();
        });
        let c = shared.snapshot();
        assert_eq!(c.epoch(), b.epoch() + 1);
        assert_eq!(c.static_count(), 2);
        vm.adopt_captured(Some(captured)).unwrap();
        assert!(Arc::ptr_eq(&vm.active, &b));
        assert_eq!((captures(&b), captures(&c)), (1, 0));
        cold_prefix(&mut vm, 1);

        vm.statics.fail_root_reserve = true;
        assert!(matches!(vm.run_named(&read, &[], &cancel),
            Err(error) if matches!(error.fault, Fault::AllocationFailure)));
        assert!(Arc::ptr_eq(&vm.active, &b));
        assert_eq!((captures(&b), captures(&c)), (1, 0));
        cold_prefix(&mut vm, 1);
        vm.statics.fail_root_reserve = false;
        assert!(matches!(
            vm.run_named(&read, &[], &cancel),
            Ok(Value::Scalar(31))
        ));
        assert!(Arc::ptr_eq(&vm.active, &c));
        assert_eq!(captures(&c), 1);
        cold_prefix(&mut vm, 2);
        assert!(!vm.heap.static_root(0).is_null());

        // A new actor can already own C before its first reservation.
        let mut late = Vm::actor(shared.clone(), RuntimeLimits::default());
        assert!(shared.changed(&late.active).is_none());
        late.statics.fail_root_reserve = true;
        assert!(matches!(late.adopt(), Err(Fault::AllocationFailure)));
        assert!(Arc::ptr_eq(&late.active, &c));
        assert_eq!(captures(&c), 1);
        cold_prefix(&mut late, 0);
        late.statics.fail_root_reserve = false;
        assert!(matches!(
            late.run_named(&read, &[], &cancel),
            Ok(Value::Scalar(31))
        ));
        assert!(Arc::ptr_eq(&late.active, &c));
        assert_eq!(captures(&c), 2);
        cold_prefix(&mut late, 2);
        assert!(!late.heap.static_root(0).is_null());
    }
}
