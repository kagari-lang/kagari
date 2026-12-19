//! Transactional publication. Runtime actors never acquire this mutex.
#[cfg(all(test, feature = "source"))]
mod patch;

use super::SharedProgram;
#[cfg(feature = "source")]
use crate::engine::source::replay::{Edit, Replay};
use crate::{ArtifactInput, Error, Result};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::evidence::Demands;
use kagari_bytecode::verify::VerifiedCompactProgram;

use kagari_runtime::compact::Update;
use std::{
    mem,
    path::Path,
    sync::{Arc, MutexGuard},
};

#[derive(Default)]
pub(super) struct Baseline {
    #[cfg(feature = "source")]
    pub(super) replay: Option<Replay>,
}

/// A fully linked successor tied to one installation and one committed revision.
#[must_use]
pub struct PreparedUpdate {
    base: Arc<Baseline>,
    next: Arc<Baseline>,
    update: Update,
}

impl SharedProgram {
    fn current(&self) -> MutexGuard<'_, Arc<Baseline>> {
        self.baseline
            .lock()
            .expect("publication coordinator poisoned")
    }

    fn stage(
        &self,
        cancel: &CancellationToken,
        build: impl FnOnce(&Baseline, &Demands) -> Result<(VerifiedCompactProgram, Baseline)>,
    ) -> Result<PreparedUpdate> {
        cancel.check()?;
        let base = self.current().clone();
        let mut next = None;
        let update = self.inner.prepare_update_with(cancel, |demands| {
            // Runtime has now pinned its base. The SDK revision must still
            // match before any candidate input is acquired.
            if !Arc::ptr_eq(&base, &self.current()) {
                return Err(Error::UpdateConflict);
            }
            let (program, baseline) = build(&base, demands)?;
            next = Some(Arc::new(baseline));
            Ok(program)
        })?;
        Ok(PreparedUpdate {
            base,
            next: next.expect("successful preparation produced a candidate"),
            update,
        })
    }

    /// Stage a complete package graph or application. Accepts a byte slice
    /// directly, or an explicit input with a root and its dependency bytes.
    pub fn prepare_update<'a>(
        &self,
        input: impl Into<ArtifactInput<'a>>,
    ) -> Result<PreparedUpdate> {
        self.prepare_update_with_cancel(input, &CancellationToken::default())
    }

    /// Pin the base before reading files or verifying any candidate input.
    pub fn prepare_update_with_cancel<'a>(
        &self,
        input: impl Into<ArtifactInput<'a>>,
        cancel: &CancellationToken,
    ) -> Result<PreparedUpdate> {
        self.stage(cancel, |_, _| {
            Ok((input.into().verify(cancel)?, Baseline::default()))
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
        let mut current = self.current();
        if !Arc::ptr_eq(&current, &draft.base) {
            return Err(Error::UpdateConflict);
        }
        cancel.check()?;
        self.inner.publish_with_cancel(draft.update, cancel)?;
        let retired = mem::replace(&mut *current, draft.next);
        drop(current);
        drop(retired);
        Ok(())
    }

    /// Publish a complete package graph or application. A successful binary
    /// publication discards source replay, even when source text is attached.
    pub fn reload(&self, input: ArtifactInput<'_>) -> Result<()> {
        self.reload_with_cancel(input, &CancellationToken::default())
    }

    /// Check cancellation through acquisition, verification, linking and publication.
    pub fn reload_with_cancel(
        &self,
        input: ArtifactInput<'_>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        self.publish_with_cancel(self.prepare_update_with_cancel(input, cancel)?, cancel)
    }

    /// Reload self-contained bytes, using the header to select the format.
    pub fn reload_bytes(&self, bytes: &[u8]) -> Result<()> {
        self.reload(ArtifactInput::bytes(bytes))
    }

    /// Reload bytes without acquiring additional dependency inputs.
    pub fn reload_bytes_with_cancel(&self, bytes: &[u8], cancel: &CancellationToken) -> Result<()> {
        self.reload_with_cancel(ArtifactInput::bytes(bytes), cancel)
    }

    /// Reload one file. Its extension must agree with the package or application header.
    pub fn reload_file(&self, path: impl AsRef<Path>) -> Result<()> {
        self.reload(ArtifactInput::file(&path))
    }

    /// Pin the base before opening the file, then verify and publish the replacement.
    pub fn reload_file_with_cancel(
        &self,
        path: impl AsRef<Path>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        self.reload_with_cancel(ArtifactInput::file(&path), cancel)
    }
}

#[cfg(feature = "source")]
impl SharedProgram {
    fn revise(
        &self,
        cancel: &CancellationToken,
        acquire: impl FnOnce(&Replay) -> Result<Edit>,
    ) -> Result<()> {
        #[cfg(test)]
        if self
            .current()
            .replay
            .as_ref()
            .is_none_or(Replay::incremental)
        {
            let draft = self.stage_patch(cancel, |base, runtime| {
                let replay = base
                    .replay
                    .as_ref()
                    .ok_or(Error::MissingCompilationContext)?;
                let (update, replay) = replay.prepare_change(
                    acquire(replay)?,
                    runtime,
                    self.inner.overflow_policy(),
                    cancel,
                )?;
                Ok((
                    update,
                    Baseline {
                        replay: Some(replay),
                    },
                ))
            })?;
            return self.publish_with_cancel(draft, cancel);
        }
        let draft = self.stage(cancel, |base, demands| {
            let candidate = acquire(
                base.replay
                    .as_ref()
                    .ok_or(Error::MissingCompilationContext)?,
            )?;
            let (program, replay) =
                candidate
                    .check(cancel)?
                    .prepare(demands, self.inner.overflow_policy(), cancel)?;
            Ok((
                program,
                Baseline {
                    replay: Some(replay),
                },
            ))
        })?;
        self.publish_with_cancel(draft, cancel)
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
