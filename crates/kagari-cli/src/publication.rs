//! Prepare a complete file alongside its destination. Replacement changes a
//! directory entry without truncating an earlier file or following an output link.

use kagari_base::observe;
use std::{
    fs::{self, OpenOptions},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::CliError;

pub(super) struct Staged(PathBuf);

impl Staged {
    pub(super) fn write(path: &Path, bytes: &[u8]) -> Result<Self, CliError> {
        Self::write_parts(path, &[bytes])
    }

    /// Synchronize one temporary file without joining large frames in memory.
    pub(super) fn write_parts(path: &Path, parts: &[&[u8]]) -> Result<Self, CliError> {
        let _stage = observe::span("store.write");
        for part in parts {
            observe::count("store.write_bytes", part.len());
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..128 {
            let temporary = path.with_file_name(format!(
                ".kg-{}-{}.tmp",
                process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)
            {
                Ok(file) => file,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(failure(path, error)),
            };
            let staged = Self(temporary);
            let result = parts
                .iter()
                .try_for_each(|part| file.write_all(part))
                .and_then(|()| file.sync_all());
            drop(file);
            result.map_err(|error| failure(path, error))?;
            return Ok(staged);
        }
        Err(CliError::message(1, "cannot allocate temporary output"))
    }

    pub(super) fn link(&self, path: &Path) -> io::Result<()> {
        fs::hard_link(&self.0, path)
    }

    pub(super) fn replace(mut self, path: &Path) -> Result<(), CliError> {
        fs::rename(&self.0, path).map_err(|error| failure(path, error))?;
        self.0.clear();
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn failure(path: &Path, error: io::Error) -> CliError {
    CliError::message(
        1,
        format!("failed to write artifact `{}`: {error}", path.display()),
    )
}
