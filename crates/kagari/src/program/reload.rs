//! Transactional publication. Runtime actors never acquire this mutex.
#[cfg(all(test, feature = "source"))]
mod patch;

use super::SharedProgram;
#[cfg(feature = "source")]
use crate::engine::source::replay::{Edit, Replay, SourceState};
use crate::{Error, Result, RuntimeErrorKind};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_runtime::compact::Update;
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

impl SharedProgram {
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
        self.inner
            .publish_with_cancel(draft.update, cancel)
            .map_err(|error| {
                if error.kind() == RuntimeErrorKind::StaleHandle {
                    Error::UpdateConflict
                } else {
                    error.into()
                }
            })?;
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
impl SharedProgram {
    fn current(&self) -> MutexGuard<'_, Option<SourceState>> {
        self.replay
            .lock()
            .expect("publication coordinator poisoned")
    }

    fn revise(
        &self,
        cancel: &CancellationToken,
        acquire: impl FnOnce(&Replay) -> Result<Edit>,
    ) -> Result<()> {
        cancel.check()?;
        // Take both facts under the coordinator, then release it before IO,
        // callbacks or compilation. A competing publication makes this draft stale.
        let (replay, base) = {
            let current = self.current();
            let replay = current.as_ref().ok_or(Error::MissingCompilationContext)?;
            (replay.clone(), self.inner.patch_base())
        };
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
        let edit = acquire(&replay)?;
        let (update, next) =
            replay.prepare_change(edit, base, self.inner.overflow_policy(), cancel)?;
        self.publish_with_cancel(
            PreparedUpdate {
                update,
                replay: Some(SourceState::checked(next)),
            },
            cancel,
        )
    }

    /// Replace the sole loose source, preserving its document identity.
    pub fn reload_source(&self, text: &str) -> Result<()> {
        self.reload_source_with_cancel(text, &CancellationToken::default())
    }

    /// Check a loose document and commit only if the base remains current.
    pub fn reload_source_with_cancel(&self, text: &str, cancel: &CancellationToken) -> Result<()> {
        self.revise(cancel, |base| base.replace(text, cancel))
    }

    /// Replace existing physical files together in the last committed capture.
    pub fn reload_files<P: AsRef<Path>, S: AsRef<str>>(
        &self,
        edits: impl IntoIterator<Item = (P, S)>,
    ) -> Result<()> {
        self.reload_files_with_cancel(edits, &CancellationToken::default())
    }

    /// Resolve package edits relative to the currently selected manifest directory.
    pub fn reload_files_with_cancel<P: AsRef<Path>, S: AsRef<str>>(
        &self,
        edits: impl IntoIterator<Item = (P, S)>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        self.revise(cancel, |base| base.files(edits, cancel))
    }

    /// Read the current manifest and its full dependency closure again.
    pub fn reload_package(&self) -> Result<()> {
        self.reload_package_with_cancel(&CancellationToken::default())
    }

    /// Reacquire from disk, replacing in-memory edits only on successful commit.
    pub fn reload_package_with_cancel(&self, cancel: &CancellationToken) -> Result<()> {
        self.revise(cancel, |base| base.package(None, cancel))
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
        self.revise(cancel, |base| base.package(Some(manifest.as_ref()), cancel))
    }
}
