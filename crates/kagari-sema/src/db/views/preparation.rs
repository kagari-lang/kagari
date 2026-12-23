//! Claims belong to one immutable view. No checker holds the mutex while working.

use crate::db::{ModuleDemand, declarations::ModuleEntry};
#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    observe,
};
use kagari_hir::collections::HashSet;
use kagari_source::identity::FileId;
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard},
    task::{Wake, Waker},
};

impl ModuleDemand {
    pub(super) fn pending(self, entry: &ModuleEntry) -> bool {
        entry.checked.get().is_none()
            && (matches!(self, Self::Analysis) || entry.evidence.no_diagnostics.get().is_none())
    }
}

#[derive(Debug, Default)]
pub(super) struct Preparation {
    active: Mutex<Active>,
    ready: Condvar,
}

#[derive(Debug, Default)]
struct Active {
    signatures: bool,
    root: bool,
    batches: Vec<Arc<HashSet<FileId>>>,
}

impl Preparation {
    fn available(
        self: &Arc<Self>,
        busy: impl Fn(&Active) -> Result<bool, Cancelled>,
        cancel: &CancellationToken,
    ) -> Result<MutexGuard<'_, Active>, Cancelled> {
        // Cancellation may wake synchronously. Subscribe before locking to avoid
        // a lost wake or a recursive acquisition from the cancellation callback.
        let _wake = cancel.subscribe(Waker::from(self.clone()));
        let mut active = self.active.lock().expect("preparation mutex");
        loop {
            cancel.check()?;
            if !busy(&active)? {
                return Ok(active);
            }
            let _wait = observe::span("sema.preparation_wait");
            active = self.ready.wait(active).expect("preparation mutex");
        }
    }

    pub(super) fn signatures(
        self: &Arc<Self>,
        cancel: &CancellationToken,
    ) -> Result<ExclusiveClaim<'_>, Cancelled> {
        let mut active = self.available(
            |active| {
                #[cfg(test)]
                if active.signatures {
                    checkpoint(Checkpoint::SignatureWait);
                }
                Ok(active.signatures)
            },
            cancel,
        )?;
        active.signatures = true;
        Ok(ExclusiveClaim(self, |active| &mut active.signatures))
    }

    pub(super) fn root(
        self: &Arc<Self>,
        cancel: &CancellationToken,
    ) -> Result<ExclusiveClaim<'_>, Cancelled> {
        let mut active = self.available(|active| Ok(active.root), cancel)?;
        active.root = true;
        Ok(ExclusiveClaim(self, |active| &mut active.root))
    }

    /// Claim a whole batch or wait without reserving any of it. Disjoint batches
    /// may proceed immediately. Recheck the cells after the previous owner exits.
    pub(super) fn modules(
        self: &Arc<Self>,
        pending: Vec<&ModuleEntry>,
        demand: ModuleDemand,
        cancel: &CancellationToken,
    ) -> Result<Option<ModuleClaim<'_>>, Cancelled> {
        let mut active = self.available(
            |active| {
                for batch in &active.batches {
                    for entry in &pending {
                        cancel.check()?;
                        if batch.contains(&entry.source().id()) {
                            #[cfg(test)]
                            checkpoint(Checkpoint::ModuleWait);
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            },
            cancel,
        )?;
        let mut selected = HashSet::default();
        for entry in pending {
            cancel.check()?;
            if demand.pending(entry) {
                selected.insert(entry.source().id());
            }
        }
        if selected.is_empty() {
            return Ok(None);
        }
        let selected = Arc::new(selected);
        active.batches.push(selected.clone());
        drop(active);
        observe::count("sema.claimed_modules", selected.len());
        Ok(Some(ModuleClaim {
            owner: self,
            selected,
        }))
    }
}

impl Wake for Preparation {
    fn wake(self: Arc<Self>) {
        let _active = self.active.lock().expect("preparation mutex");
        self.ready.notify_all();
    }
}

/// Release after publication, cancellation, error or unwind.
pub(super) struct ExclusiveClaim<'a>(&'a Preparation, fn(&mut Active) -> &mut bool);

impl Drop for ExclusiveClaim<'_> {
    fn drop(&mut self) {
        *(self.1)(&mut self.0.active.lock().expect("preparation mutex")) = false;
        self.0.ready.notify_all();
    }
}

pub(super) struct ModuleClaim<'a> {
    owner: &'a Preparation,
    pub(super) selected: Arc<HashSet<FileId>>,
}

impl Drop for ModuleClaim<'_> {
    fn drop(&mut self) {
        let mut active = self.owner.active.lock().expect("preparation mutex");
        active
            .batches
            .retain(|batch| !Arc::ptr_eq(batch, &self.selected));
        self.owner.ready.notify_all();
    }
}
