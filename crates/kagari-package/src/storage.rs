//! The permanent lock coordinates cooperating processes. As for source
//! acquisition, the host controls changes to the enclosing filesystem.

pub mod publication;

use kagari_base::cancellation::CancellationToken;
use std::{
    fs::{self, File, FileType, Metadata, OpenOptions, TryLockError},
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
    thread,
    time::Duration,
};
#[cfg(windows)]
use std::{
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::Prefix,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

/// Failure to acquire or update managed package storage.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid build store '{}': {message}", path.display())]
    Invalid {
        path: PathBuf,
        message: &'static str,
    },

    #[error("cannot access build store '{}': {source}", path.display())]
    Access { path: PathBuf, source: io::Error },

    #[error("failed to write artifact `{}`: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },

    #[error("store operation cancelled")]
    Cancelled,

    #[error("build store is busy")]
    Busy,
}

/// Root of a managed package store, shared by CLI and embedding hosts.
pub struct Store {
    root: PathBuf,
}

// A separate open handle per acquisition avoids the platform-dependent
// semantics of trying to lock a duplicate of an already locked descriptor.
#[must_use = "hold the guard until all protected filesystem operations finish"]
pub struct Guard {
    _file: File,
}

impl Store {
    /// Open the exact store root. When creating, validate the complete
    /// route before claiming a lock shared by all cooperating processes.
    pub fn open(parent: &Path, create: bool) -> Result<Option<Self>, Error> {
        let path = store_path(parent)?;
        if !directory(&path, create)? {
            return Ok(None);
        }
        let root = path.canonicalize().map_err(|error| failure(&path, error))?;
        let lock = root.join(".lock");
        if !file(&lock)? {
            // A declarations-only tree does not yet own a build namespace.
            // Recheck the lock if another creator could have published a profile.
            for profile in ["dev", "release", "sdk"] {
                let path = root.join(profile);
                if entry(&path)?.is_some() && !file(&lock)? {
                    return Err(invalid(&path, "profile exists without a store lock"));
                }
            }
            if !create {
                return Ok(file(&lock)?.then_some(Self { root }));
            }
            match File::create_new(&lock) {
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists && file(&lock)? => {}
                Err(error) => return Err(failure(&lock, error)),
            }
        }
        Ok(Some(Self { root }))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn read(&self, cancel: &CancellationToken) -> Result<Guard, Error> {
        self.acquire(cancel, false, true)
    }

    pub fn write(&self, cancel: &CancellationToken) -> Result<Guard, Error> {
        self.acquire(cancel, true, true)
    }

    /// Take a shared lock without waiting on another writer.
    pub fn try_read(&self, cancel: &CancellationToken) -> Result<Guard, Error> {
        self.acquire(cancel, false, false)
    }

    /// Take an exclusive lock without waiting on existing readers or writers.
    pub fn try_write(&self, cancel: &CancellationToken) -> Result<Guard, Error> {
        self.acquire(cancel, true, false)
    }

    fn acquire(
        &self,
        cancel: &CancellationToken,
        exclusive: bool,
        wait: bool,
    ) -> Result<Guard, Error> {
        let check = || cancel.check().map_err(|_| Error::Cancelled);
        check()?;
        let path = self.root.join(".lock");
        if !directory(&self.root, false)? || !file(&path)? {
            return Err(invalid(&path, "store lock disappeared"));
        }
        let mut options = OpenOptions::new();
        options.read(true).write(exclusive);
        #[cfg(windows)]
        options
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        let handle = options.open(&path).map_err(|error| failure(&path, error))?;
        let metadata = handle.metadata().map_err(|error| failure(&path, error))?;
        if !metadata.is_file() || link(&metadata) {
            return Err(invalid(&path, "expected a regular lock file"));
        }
        loop {
            check()?;
            let result = if exclusive {
                handle.try_lock()
            } else {
                handle.try_lock_shared()
            };
            match result {
                Ok(()) => {
                    check()?;
                    return Ok(Guard { _file: handle });
                }
                Err(TryLockError::WouldBlock) if !wait => return Err(Error::Busy),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
                Err(TryLockError::Error(error)) if error.kind() == ErrorKind::Interrupted => {}
                Err(TryLockError::Error(error)) => return Err(failure(&path, error)),
            }
        }
    }
}

// A user-selected target directory can be relative to an existing ancestor.
// Validate a route before collapsing it so "link/.." cannot hide a redirect.
fn store_path(parent: &Path) -> Result<PathBuf, Error> {
    if !parent.is_absolute() {
        return Err(invalid(parent, "expected an absolute target directory"));
    }
    let mut path = PathBuf::new();
    for component in parent.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !directory(&path, false)? || !path.pop() {
                    return Err(invalid(parent, "cannot resolve target directory parent"));
                }
            }
            #[cfg(windows)]
            Component::Prefix(prefix)
                if matches!(prefix.kind(), Prefix::DeviceNS(_) | Prefix::Verbatim(_)) =>
            {
                return Err(invalid(parent, "unsupported target directory prefix"));
            }
            #[cfg(windows)]
            Component::Normal(name) => {
                let text = name.to_string_lossy();
                if text.contains([':', '/', '\\']) || text.ends_with(['.', ' ']) {
                    return Err(invalid(parent, "ambiguous target directory component"));
                }
                path.push(name);
            }
            _ => path.push(component),
        }
    }
    Ok(path)
}

/// Check ancestors from the filesystem root before inspecting or creating a
/// child. A competing creator must also have installed an ordinary directory.
pub fn directory(path: &Path, create: bool) -> Result<bool, Error> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(invalid(
            path,
            "expected an absolute managed directory without '..'",
        ));
    }
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let mut kind = entry(part)?;
        if kind.is_none() && create {
            match fs::create_dir(part) {
                Ok(()) => {}
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(failure(part, error)),
            }
            kind = entry(part)?;
        }
        match kind {
            Some(kind) if kind.is_dir() => {}
            None if !create => return Ok(false),
            _ => return Err(invalid(part, "expected a directory")),
        }
    }
    Ok(true)
}

/// The caller already validated the parent directory under the store lock.
pub fn file(path: &Path) -> Result<bool, Error> {
    match entry(path)? {
        None => Ok(false),
        Some(kind) if kind.is_file() => Ok(true),
        _ => Err(invalid(path, "expected a regular file")),
    }
}

fn entry(path: &Path) -> Result<Option<FileType>, Error> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if link(&metadata) => {
            Err(invalid(path, "links and reparse points are not allowed"))
        }
        Ok(metadata) => Ok(Some(metadata.file_type())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failure(path, error)),
    }
}

#[cfg(windows)]
pub fn link(metadata: &Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
pub fn link(metadata: &Metadata) -> bool {
    metadata.is_symlink()
}

fn invalid(path: &Path, message: &'static str) -> Error {
    Error::Invalid {
        path: path.to_owned(),
        message,
    }
}

fn failure(path: &Path, source: io::Error) -> Error {
    Error::Access {
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::process::Command;
    use std::{
        process,
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc::{self, RecvTimeoutError},
        },
    };

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let parent = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .unwrap()
                .join("target/store-tests");
            fs::create_dir_all(&parent).unwrap();
            loop {
                let path = parent.join(format!(
                    "{}-{}",
                    process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                    Err(error) => panic!("create test fixture: {error}"),
                }
            }
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn cleanup_probe_leaves_missing_and_foreign_namespaces_untouched() {
        let fixture = Directory::new();
        let parent = fixture.0.join("shared");
        assert!(
            Store::open(&parent.join("kagari"), false)
                .unwrap()
                .is_none()
        );
        assert!(!parent.exists());
        let root = parent.join("kagari");
        fs::create_dir_all(root.join("declarations")).unwrap();
        assert!(
            Store::open(&parent.join("kagari"), false)
                .unwrap()
                .is_none()
        );
        assert!(!root.join(".lock").exists());
        let profile = root.join("release");
        fs::create_dir(&profile).unwrap();
        fs::write(profile.join("mine"), "outside").unwrap();
        for create in [false, true] {
            assert!(
                matches!(Store::open(&parent.join("kagari"), create), Err(error)
                if error.to_string().contains("profile exists without a store lock"))
            );
            assert!(!root.join(".lock").exists());
        }
        assert_eq!(fs::read(profile.join("mine")).unwrap(), b"outside");
        assert!(
            directory(&profile.join("mine/deps"), true)
                .unwrap_err()
                .to_string()
                .contains("expected a directory")
        );
        assert!(
            file(&profile)
                .unwrap_err()
                .to_string()
                .contains("expected a regular file")
        );
    }

    #[test]
    fn readers_exclude_cleanup_and_waiting_writers_can_cancel() {
        let fixture = Directory::new();
        fs::create_dir(fixture.0.join("caller")).unwrap();
        let store = Store::open(&fixture.0.join("caller/../shared/kagari"), true)
            .unwrap()
            .unwrap();
        let canonical = fixture.0.join("shared").canonicalize().unwrap();
        assert_eq!(store.root(), canonical.join("kagari"));
        let peer = Store::open(&canonical.join("kagari"), false)
            .unwrap()
            .unwrap();
        let lock = store.root().join(".lock");
        let reader = store.read(&Default::default()).unwrap();
        File::open(&lock).unwrap().try_lock_shared().unwrap();
        let second = peer.read(&Default::default()).unwrap();
        drop(reader);
        let probe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock)
            .unwrap();
        assert!(matches!(probe.try_lock(), Err(TryLockError::WouldBlock)));

        thread::scope(|scope| {
            let cancel = CancellationToken::default();
            let signal = cancel.clone();
            let (ready, started) = mpsc::sync_channel(0);
            let (sender, result) = mpsc::channel();
            scope.spawn(move || {
                ready.send(()).unwrap();
                let outcome = peer
                    .write(&signal)
                    .map(drop)
                    .map_err(|error| error.to_string());
                let _ = sender.send(outcome);
            });
            started.recv().unwrap();
            let waiting = result.recv_timeout(Duration::from_millis(80));
            cancel.cancel();
            let stopped = result.recv_timeout(Duration::from_secs(5));
            // Unblock even a broken non-cancellable implementation before asserting.
            drop(second);
            assert_eq!(waiting, Err(RecvTimeoutError::Timeout));
            assert!(stopped.unwrap().unwrap_err().contains("cancelled"));
        });
        let writer = store.write(&Default::default()).unwrap();
        assert!(matches!(
            File::open(&lock).unwrap().try_lock_shared(),
            Err(TryLockError::WouldBlock)
        ));
        drop(writer);
        assert!(lock.is_file());
    }

    #[cfg(any(unix, windows))]
    fn assert_link_rejected<T>(result: Result<T, Error>) {
        let Err(error) = result else {
            panic!("redirect was accepted");
        };
        assert!(
            error.to_string().contains("links and reparse points"),
            "{error}"
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn redirects_cannot_hide_in_a_target_or_its_ancestors() {
        let fixture = Directory::new();
        let destination = fixture.0.join("other");
        let redirect = fixture.0.join("redirect");
        fs::create_dir(&destination).unwrap();
        #[cfg(unix)]
        symlink(&destination, &redirect).unwrap();
        #[cfg(windows)]
        {
            let result = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command",
                    "New-Item -ItemType Junction -Path $env:KG_LINK -Target $env:KG_TARGET -ErrorAction Stop | Out-Null"])
                .env("KG_LINK", &redirect)
                .env("KG_TARGET", &destination)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        assert_link_rejected(directory(&redirect.join("child"), true));
        assert_link_rejected(Store::open(&redirect, false));
        assert_link_rejected(Store::open(&redirect.join("../target"), true));
        assert!(!fixture.0.join("target").exists());
        assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
        #[cfg(windows)]
        fs::remove_dir(redirect).unwrap();
        #[cfg(unix)]
        {
            fs::remove_file(redirect).unwrap();
            let root = fixture.0.join("kagari");
            fs::create_dir(&root).unwrap();
            symlink(destination.join("missing"), root.join(".lock")).unwrap();
            assert_link_rejected(Store::open(&root, true));
            assert!(!destination.join("missing").exists());
        }
    }
}
