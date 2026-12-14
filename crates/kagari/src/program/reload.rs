//! Transactional publication. Runtime actors never acquire this mutex.
use super::SharedProgram;
#[cfg(feature = "source")]
use crate::engine::source::replay::{Candidate, Replay};
use crate::{Error, Result};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact, verify::VerifiedCompactProgram, wire::MAX_FILE_BYTES,
};
use kagari_exec::{exec_types::named::NamedDeclaration, updates::DemandEnvelope};
use kagari_runtime::compact::Update;
use std::{
    fs::File,
    io::Read,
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

pub(crate) fn read_bounded(path: &Path, max: usize, cancel: &CancellationToken) -> Result<Vec<u8>> {
    cancel.check()?;
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 16 * 1024];
    loop {
        cancel.check()?;
        let len = file.read(&mut chunk)?;
        if len == 0 {
            return Ok(bytes);
        }
        if len > max - bytes.len() {
            return Err(Error::Configuration("input exceeds byte limit".into()));
        }
        bytes.extend_from_slice(&chunk[..len]);
    }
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
        build: impl FnOnce(
            &Baseline,
            &DemandEnvelope,
            &[NamedDeclaration],
        ) -> Result<(VerifiedCompactProgram, Baseline)>,
    ) -> Result<PreparedUpdate> {
        cancel.check()?;
        let base = self.current().clone();
        let mut next = None;
        let update = self.inner.prepare_update_with(cancel, |demands, headers| {
            // Runtime has now pinned its base. The SDK revision must still
            // match before any candidate input is acquired.
            if !Arc::ptr_eq(&base, &self.current()) {
                return Err(Error::UpdateConflict);
            }
            let (program, baseline) = build(&base, demands, headers)?;
            next = Some(Arc::new(baseline));
            Ok(program)
        })?;
        Ok(PreparedUpdate {
            base,
            next: next.expect("successful preparation produced a candidate"),
            update,
        })
    }

    /// Stage a complete KBC successor. Publishing it discards source replay.
    pub fn prepare_update(&self, bytes: &[u8]) -> Result<PreparedUpdate> {
        self.prepare_update_with_cancel(bytes, &CancellationToken::default())
    }

    /// Pin the base before decoding the supplied artifact.
    pub fn prepare_update_with_cancel(
        &self,
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<PreparedUpdate> {
        self.stage(cancel, |_, _, _| binary(bytes, cancel))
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
        self.inner.publish(draft.update)?;
        let retired = mem::replace(&mut *current, draft.next);
        drop(current);
        drop(retired);
        Ok(())
    }

    /// Verify and publish complete KBC bytes.
    pub fn reload_bytes(&self, bytes: &[u8]) -> Result<()> {
        self.reload_bytes_with_cancel(bytes, &CancellationToken::default())
    }

    /// Verify and publish KBC with cooperative cancellation.
    pub fn reload_bytes_with_cancel(&self, bytes: &[u8], cancel: &CancellationToken) -> Result<()> {
        self.publish_with_cancel(self.prepare_update_with_cancel(bytes, cancel)?, cancel)
    }

    /// Acquire a KBC file and publish it against the initial revision.
    pub fn reload_kbc_file(&self, path: impl AsRef<Path>) -> Result<()> {
        self.reload_kbc_file_with_cancel(path, &CancellationToken::default())
    }

    /// Pin the base before reading the file.
    pub fn reload_kbc_file_with_cancel(
        &self,
        path: impl AsRef<Path>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let draft = self.stage(cancel, |_, _, _| {
            binary(
                &read_bounded(path.as_ref(), MAX_FILE_BYTES, cancel)?,
                cancel,
            )
        })?;
        self.publish_with_cancel(draft, cancel)
    }
}

fn binary(bytes: &[u8], cancel: &CancellationToken) -> Result<(VerifiedCompactProgram, Baseline)> {
    Ok((
        CompactArtifact::from_bytes(bytes, cancel)?.into_parts().0,
        Baseline::default(),
    ))
}

#[cfg(feature = "source")]
impl SharedProgram {
    fn revise(
        &self,
        cancel: &CancellationToken,
        acquire: impl FnOnce(&Replay) -> Result<Candidate>,
    ) -> Result<()> {
        let draft = self.stage(cancel, |base, demands, headers| {
            let candidate = acquire(
                base.replay
                    .as_ref()
                    .ok_or(Error::MissingCompilationContext)?,
            )?;
            let (program, replay) = candidate.prepare(demands, headers, cancel)?;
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
