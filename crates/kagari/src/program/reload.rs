//! Transactional publication. Runtime actors never acquire this mutex.
#[cfg(all(test, feature = "source"))]
mod patch;

use super::Program;
#[cfg(all(feature = "aot-load", not(target_family = "wasm")))]
use crate::aot::AotBundle;
#[cfg(feature = "source")]
use crate::engine::source::replay::{Edit, Replay, SourceState};
use crate::{Error, Result, RuntimeErrorKind};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
#[cfg(feature = "source")]
use kagari_package::snapshot::ProgramInputs;
use kagari_runtime::compact::Update;
#[cfg(feature = "source")]
use kagari_runtime::compact::patch::PatchBase;
use std::collections::HashSet;
#[cfg(feature = "source")]
use std::{
    mem,
    path::Path,
    sync::{Arc, MutexGuard},
};

/// A linked change tied to one installation and one committed revision.
#[must_use]
pub struct PreparedUpdate {
    update: Update,
    #[cfg(feature = "source")]
    replay: Option<SourceState>,
}

impl Program {
    /// Stage a trusted complete Reloadable bundle for this exact predecessor.
    /// The installation keeps its provider authority, update scope and entry policy.
    #[cfg(all(feature = "aot-load", not(target_family = "wasm")))]
    pub fn prepare_aot(
        &self,
        expected: [u8; 32],
        bundle: AotBundle,
        cancel: &CancellationToken,
    ) -> Result<PreparedUpdate> {
        cancel.check()?;
        Ok(PreparedUpdate {
            update: bundle.prepare(self.inner.patch_base(), expected, cancel)?,
            #[cfg(feature = "source")]
            replay: None,
        })
    }

    /// Verify and link independent patch bytes against the current revision.
    /// The host supplies the modules this producer may change. The draft
    /// owns its inputs. Publishing it discards any source replay context.
    pub fn prepare_patch(
        &self,
        bytes: &[u8],
        owners: &HashSet<ModuleIdentity>,
        cancel: &CancellationToken,
    ) -> Result<PreparedUpdate> {
        cancel.check()?;
        Ok(PreparedUpdate {
            update: self
                .inner
                .patch_base()
                .prepare_bytes(bytes, owners, cancel)?,
            #[cfg(feature = "source")]
            replay: None,
        })
    }

    /// Commit a prepared successor exactly once, rejecting stale or foreign drafts.
    pub fn publish(&self, draft: PreparedUpdate) -> Result<()> {
        self.publish_with_cancel(draft, &CancellationToken::default())
    }

    /// Cancellation observed after commit does not change the result.
    pub fn publish_with_cancel(
        &self,
        draft: PreparedUpdate,
        cancel: &CancellationToken,
    ) -> Result<()> {
        #[cfg(feature = "source")]
        let mut current = self.current();
        // Runtime checks the exact installation and predecessor under its
        // publication lock. A stale draft need not retain the old source.
        let commit = || {
            self.inner
                .publish_with_cancel(draft.update, cancel)
                .map_err(|error| {
                    if error.kind() == RuntimeErrorKind::StaleHandle {
                        Error::UpdateConflict
                    } else {
                        error.into()
                    }
                })
        };
        #[cfg(all(
            feature = "source",
            feature = "debug-server",
            not(target_family = "wasm")
        ))]
        let commit = || match &self.debug {
            Some(server) => server.publish(current.as_ref(), draft.replay.as_ref(), cancel, commit),
            None => commit(),
        };
        commit()?;
        #[cfg(feature = "source")]
        {
            let retired = mem::replace(&mut *current, draft.replay);
            drop(current);
            drop(retired);
        }
        Ok(())
    }
}

#[cfg(feature = "source")]
impl Program {
    pub(super) fn current(&self) -> MutexGuard<'_, Option<SourceState>> {
        self.replay
            .lock()
            .expect("publication coordinator poisoned")
    }

    fn source_base(&self, cancel: &CancellationToken) -> Result<(SourceState, PatchBase)> {
        cancel.check()?;
        // Take both facts under the coordinator, then release it before IO,
        // callbacks or compilation. A competing publication makes this draft stale.
        let current = self.current();
        let replay = current.as_ref().ok_or(Error::MissingCompilationContext)?;
        Ok((replay.clone(), self.inner.patch_base()))
    }

    fn revise(
        &self,
        (replay, base): (SourceState, PatchBase),
        cancel: &CancellationToken,
        acquire: impl FnOnce(&Replay) -> Result<Edit>,
    ) -> Result<()> {
        let replay = match replay {
            SourceState::Checked(ready) => ready,
            SourceState::Captured(capture) => {
                let ready = capture.recover(cancel)?;
                // A rejected first edit should not force another baseline
                // reconstruction. Never put source back after a binary update.
                let mut current = self.current();
                if matches!(&*current, Some(SourceState::Captured(old)) if Arc::ptr_eq(old, &capture))
                {
                    *current = Some(SourceState::Checked(Arc::clone(&ready)));
                }
                ready
            }
        };
        let mut edit = acquire(&replay)?;
        let refresh = edit.refresh.take();
        let overflow = self.inner.overflow_policy();
        let (update, next) = replay.prepare_change(edit, base, overflow, cancel)?;
        let next = Arc::new(next);
        self.publish_with_cancel(
            PreparedUpdate {
                update,
                replay: Some(SourceState::Checked(Arc::clone(&next))),
            },
            cancel,
        )?;
        if let Some(cache) = refresh {
            next.refresh(cache, overflow, cancel);
        }
        Ok(())
    }

    /// Replace the sole loose source, preserving its document identity.
    pub fn reload_source(&self, text: &str) -> Result<()> {
        self.reload_source_with_cancel(text, &CancellationToken::default())
    }

    /// Check a loose document and commit only if the base remains current.
    pub fn reload_source_with_cancel(&self, text: &str, cancel: &CancellationToken) -> Result<()> {
        self.revise(self.source_base(cancel)?, cancel, |base| {
            base.replace(text, cancel)
        })
    }

    /// Replace existing physical files together in the last committed capture.
    pub fn reload_files<P: AsRef<Path>, S: AsRef<str>>(
        &self,
        edits: impl IntoIterator<Item = (P, S)>,
    ) -> Result<()> {
        self.reload_files_with_cancel(edits, &CancellationToken::default())
    }

    /// Resolve package edits relative to the captured project input root.
    pub fn reload_files_with_cancel<P: AsRef<Path>, S: AsRef<str>>(
        &self,
        edits: impl IntoIterator<Item = (P, S)>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        self.revise(self.source_base(cancel)?, cancel, |base| {
            base.files(edits, cancel)
        })
    }

    /// Publish a compatible replacement of a captured package closure.
    /// Disk programs retain their disk acquisition policy and reject this operation.
    pub fn reload_inputs(&self, inputs: &ProgramInputs) -> Result<()> {
        self.reload_inputs_with_cancel(inputs, &CancellationToken::default())
    }

    /// Keep the installed code and replay baseline on rejection or cancellation.
    pub fn reload_inputs_with_cancel(
        &self,
        inputs: &ProgramInputs,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let base = self.source_base(cancel)?;
        let SourceState::Checked(replay) = &base.0 else {
            return Err(Error::Configuration("expected a captured package".into()));
        };
        let edit = replay.inputs(inputs, cancel)?;
        self.revise(base, cancel, |_| Ok(edit))
    }

    fn reload_disk(
        &self,
        manifest: Option<&Path>,
        changed_only: bool,
        cancel: &CancellationToken,
    ) -> Result<bool> {
        let base = self.source_base(cancel)?;
        let Some(edit) =
            base.0
                .disk(manifest, changed_only, self.inner.overflow_policy(), cancel)?
        else {
            return Ok(false);
        };
        self.revise(base, cancel, |_| Ok(edit))?;
        Ok(true)
    }

    /// Poll the selected package. Unchanged disk inputs keep any in-memory edits.
    /// Return true only after publishing a complete replacement from disk.
    pub fn reload_changed(&self) -> Result<bool> {
        self.reload_changed_with_cancel(&CancellationToken::default())
    }

    /// As [Self::reload_changed], with cooperative cancellation before publication.
    pub fn reload_changed_with_cancel(&self, cancel: &CancellationToken) -> Result<bool> {
        self.reload_disk(None, true, cancel)
    }

    /// Read the current manifest and its full dependency closure again.
    pub fn reload_package(&self) -> Result<()> {
        self.reload_package_with_cancel(&CancellationToken::default())
    }

    /// Reacquire from disk, replacing in-memory edits only on successful commit.
    pub fn reload_package_with_cancel(&self, cancel: &CancellationToken) -> Result<()> {
        self.reload_disk(None, false, cancel).map(|_| ())
    }

    /// Switch to a staged directory with the same package identity.
    pub fn reload_package_from(&self, manifest: impl AsRef<Path>) -> Result<()> {
        self.reload_package_from_with_cancel(manifest, &CancellationToken::default())
    }

    /// Update code and the active manifest together after cancellation checks.
    pub fn reload_package_from_with_cancel(
        &self,
        manifest: impl AsRef<Path>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        self.reload_disk(Some(manifest.as_ref()), false, cancel)
            .map(|_| ())
    }
}
