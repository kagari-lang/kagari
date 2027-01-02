//! Explicit loading of trusted native bundles without compiler dependencies.
mod compact;

pub use compact::AotBundle;

use crate::{Engine, Program, Result as SdkResult};
use blake3::Hasher;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::native::NativeCodeOwner,
    native_bundle::{ReloadScope, UpdateMode},
};
use libloading::Library;
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

pub(crate) const BUILD_CONTRACT: &str = env!("KAGARI_NATIVE_BUILD_CONTRACT");

/// Which entry must be present in the mounted image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AotPolicy {
    /// Require DLL code for the normal entry. Other script bodies may interpret.
    RequireEntry,
    /// Allow interpretation of bodies missing DLL code, including the normal entry.
    AllowFallback,
}

#[derive(Debug, thiserror::Error)]
#[error("AOT: {0}")]
pub struct AotError(pub String);

impl From<io::Error> for AotError {
    fn from(error: io::Error) -> Self {
        Self(error.to_string())
    }
}

#[derive(Debug)]
struct LibraryOwner {
    _library: Library,
}

impl NativeCodeOwner for LibraryOwner {}

/// Bind the deployment assumption to the exact DLL before opening it.
pub(crate) fn image_digest(
    updates: UpdateMode,
    scope: &ReloadScope,
    mut image: impl Read,
    cancel: &CancellationToken,
) -> Result<[u8; 32], AotError> {
    let mut digest = Hasher::new();
    digest.update(match updates {
        UpdateMode::Static => b"static\0",
        UpdateMode::Reloadable => b"reloadable\0",
    });
    if let Some(ids) = &scope.0 {
        digest.update(b"allowlist\0");
        digest.update(&(ids.len() as u64).to_le_bytes());
        for id in ids.iter() {
            check_cancel(cancel)?;
            digest.update(&(id.as_str().len() as u64).to_le_bytes());
            digest.update(id.as_str().as_bytes());
        }
    }
    let mut seen = false;
    let mut buffer = [0; 32 * 1024];
    loop {
        check_cancel(cancel)?;
        let read = image.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        seen = true;
        digest.update(&buffer[..read]);
    }
    if !seen {
        return Err(AotError(
            "bundle image is empty or its digest differs".into(),
        ));
    }
    Ok(*digest.finalize().as_bytes())
}

pub(crate) fn check_cancel(cancel: &CancellationToken) -> Result<(), AotError> {
    cancel.check().map_err(|_| AotError("cancelled".into()))
}

pub(crate) fn read_bounded(
    path: &Path,
    limit: u64,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, AotError> {
    check_cancel(cancel)?;
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    if length > limit || length > isize::MAX as u64 {
        return Err(AotError("bundle file size limit exceeded".into()));
    }
    let length = length as usize;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| AotError("cannot allocate bundle file bytes".into()))?;
    let mut buffer = [0; 32 * 1024];
    loop {
        check_cancel(cancel)?;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        if count > length - bytes.len() {
            return Err(AotError("bundle file size changed during read".into()));
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
    if bytes.len() != length {
        return Err(AotError("bundle file size changed during read".into()));
    }
    Ok(bytes)
}

#[cfg(windows)]
unsafe fn load_library(path: &Path) -> Result<Library, AotError> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library as WindowsLibrary,
    };
    // SAFETY: propagated trusted immutable deployment obligation from load.
    unsafe {
        WindowsLibrary::load_with_flags(
            path,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map(Into::into)
    .map_err(|e| AotError(e.to_string()))
}

#[cfg(not(windows))]
unsafe fn load_library(_: &Path) -> Result<Library, AotError> {
    Err(AotError("unsupported AOT platform".into()))
}

#[cfg(all(test, feature = "source"))]
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

#[cfg(all(test, feature = "source"))]
pub(crate) struct TestDirectory(pub PathBuf);

#[cfg(all(test, feature = "source"))]
impl TestDirectory {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        fs::create_dir_all(&target).unwrap();
        let path = target.join(format!(
            "compact-aot-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

#[cfg(all(test, feature = "source"))]
impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Engine {
    /// Admit an already authenticated and loaded native bundle.
    /// The resulting program inherits actor limits and has no source baseline.
    pub fn link_aot(
        &self,
        bundle: AotBundle,
        policy: AotPolicy,
        cancel: &CancellationToken,
    ) -> SdkResult<Program> {
        cancel.check()?;
        let inner = bundle.link(&self.0.engine, policy, cancel)?;
        Ok(Program::new(
            inner,
            self,
            #[cfg(feature = "source")]
            None,
            #[cfg(feature = "debug-server")]
            None,
        ))
    }
}
