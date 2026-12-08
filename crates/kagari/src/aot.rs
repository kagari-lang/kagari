//! Explicit loading of trusted native bundles without compiler dependencies.
mod compact;

pub use compact::AotBundle;

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native::NativeCodeOwner;
use libloading::Library;
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

pub(crate) const BUILD_CONTRACT: &str = env!("KAGARI_NATIVE_BUILD_CONTRACT");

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

pub(crate) fn check_cancel(cancel: &CancellationToken) -> Result<(), AotError> {
    cancel.check().map_err(|_| AotError("cancelled".into()))
}

pub(crate) fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, AotError> {
    let file = File::open(path)?;
    if file.metadata()?.len() > limit {
        return Err(AotError("bundle file size limit exceeded".into()));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(AotError("bundle file size limit exceeded".into()));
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

#[cfg(all(
    test,
    feature = "source",
    feature = "aot-build",
    target_arch = "x86_64",
    target_os = "windows",
    target_env = "msvc"
))]
mod tests;
