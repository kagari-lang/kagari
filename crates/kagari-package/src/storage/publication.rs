//! Prepare a complete file alongside its destination. Replacement changes a
//! directory entry without truncating an earlier file or following an output link.

use super::Error;
use kagari_base::{cancellation::CancellationToken, observe};
use std::{
    fs::{self, OpenOptions},
    io::{self, Error as IoError, ErrorKind, Write},
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
};

/// A complete temporary file. Dropping it before publication cancels the write.
pub struct Staged(PathBuf);

impl Staged {
    pub fn write(path: &Path, bytes: &[u8]) -> Result<Self, Error> {
        Self::write_parts(path, &[bytes], &CancellationToken::default())
    }

    /// Synchronize one temporary file without joining large frames in memory.
    pub fn write_parts(
        path: &Path,
        parts: &[&[u8]],
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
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
                .try_for_each(|part| {
                    for chunk in part.chunks(64 * 1024) {
                        cancel.check().map_err(|_| Error::Cancelled)?;
                        file.write_all(chunk)
                            .map_err(|error| failure(path, error))?;
                    }
                    Ok::<_, Error>(())
                })
                .and_then(|()| file.sync_all().map_err(|error| failure(path, error)));
            drop(file);
            result?;
            return Ok(staged);
        }
        Err(failure(
            path,
            IoError::other("cannot allocate temporary output"),
        ))
    }

    pub fn link(&self, path: &Path) -> io::Result<()> {
        fs::hard_link(&self.0, path)
    }

    pub fn replace(mut self, path: &Path) -> Result<(), Error> {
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

fn failure(path: &Path, source: IoError) -> Error {
    Error::Write {
        path: path.to_owned(),
        source,
    }
}
