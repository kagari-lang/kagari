//! Per-request artifact inputs. Only the explicitly supplied file may be read.
use crate::{Engine, Error, Program, Result};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifact, CompactArtifactError, MAX_DEPENDENCIES},
    verify::VerifiedCompactProgram,
    wire::{CompactCodecError, MAX_FILE_BYTES},
};
use std::{
    borrow::Cow,
    fs::File,
    io::{Error as IoError, Read},
    path::Path,
};

/// One borrowed root plus a complete, unordered set of dependency package bytes.
/// Loading, staging and reloading borrow this selection only for that operation.
/// An application must supply its own graph and rejects additional dependencies.
///
/// ```no_run
/// use kagari::{ArtifactInput, Engine, Program};
///
/// fn load(engine: &Engine, root: &[u8], library: &[u8]) -> kagari::Result<Program> {
///     engine.load(ArtifactInput::bytes(root).with_dependencies(&[library]))
/// }
/// ```
#[derive(Clone, Copy)]
pub struct ArtifactInput<'a> {
    root: Root<'a>,
    dependencies: &'a [&'a [u8]],
}

#[derive(Clone, Copy)]
enum Root<'a> {
    Bytes(&'a [u8]),
    File(&'a Path),
}

impl<'a> ArtifactInput<'a> {
    /// Use the binary header to identify a borrowed package or application.
    pub fn bytes(bytes: &'a [u8]) -> Self {
        Self {
            root: Root::Bytes(bytes),
            dependencies: &[],
        }
    }

    /// Defer file IO until admission. The suffix must match the binary header.
    pub fn file(path: &'a (impl AsRef<Path> + ?Sized)) -> Self {
        Self {
            root: Root::File(path.as_ref()),
            dependencies: &[],
        }
    }

    /// Set the exact dependency inputs for this request. The loader never
    /// searches neighboring files or reuses dependencies from earlier requests.
    #[must_use]
    pub fn with_dependencies(mut self, dependencies: &'a [&'a [u8]]) -> Self {
        self.dependencies = dependencies;
        self
    }

    pub(crate) fn verify(self, cancel: &CancellationToken) -> Result<VerifiedCompactProgram> {
        cancel.check()?;
        // Bound acquisition before allocating a file buffer. Bytecode applies
        // the same limits independently to all callers during graph resolution.
        let bytes: Cow<'_, [u8]> = match self.root {
            Root::Bytes(bytes) => Cow::Borrowed(bytes),
            Root::File(path) => {
                let budget = root_budget(self.dependencies)?;
                let bytes = read_bounded(path, budget, cancel)?;
                let kind = ArtifactKind::detect(&bytes)?;
                if path.extension().and_then(|s| s.to_str()) != Some(kind.extension()) {
                    return Err(Error::Configuration(format!(
                        "artifact header requires a .{} extension for {}",
                        kind.extension(),
                        path.display()
                    )));
                }
                Cow::Owned(bytes)
            }
        };
        let artifact =
            CompactArtifact::from_bytes_with_dependencies(&bytes, self.dependencies, cancel)?;
        Ok(artifact.into_parts().0)
    }
}

impl<'a, T: AsRef<[u8]> + ?Sized> From<&'a T> for ArtifactInput<'a> {
    fn from(bytes: &'a T) -> Self {
        Self::bytes(bytes.as_ref())
    }
}

fn root_budget(dependencies: &[&[u8]]) -> Result<usize> {
    if dependencies.len() > MAX_DEPENDENCIES {
        return Err(
            CompactArtifactError::Codec(CompactCodecError::Limit("dependency count")).into(),
        );
    }
    dependencies
        .iter()
        .try_fold(MAX_FILE_BYTES, |remaining, bytes| {
            remaining.checked_sub(bytes.len()).ok_or_else(|| {
                CompactArtifactError::Codec(CompactCodecError::Limit("artifact graph bytes")).into()
            })
        })
}

pub(super) fn read_bounded(path: &Path, max: usize, cancel: &CancellationToken) -> Result<Vec<u8>> {
    cancel.check()?;
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    let mut chunk = [0; 16 * 1024];
    loop {
        cancel.check()?;
        let len = file.read(&mut chunk)?;
        if len == 0 {
            cancel.check()?;
            return Ok(bytes);
        }
        if len > max - bytes.len() {
            return Err(Error::Configuration("input exceeds byte limit".into()));
        }
        bytes.try_reserve(len).map_err(IoError::other)?;
        bytes.extend_from_slice(&chunk[..len]);
    }
}

impl Engine {
    /// Verify and link exactly the supplied root and dependencies. No script
    /// runs during loading and attached sources cannot enable source replay.
    pub fn load(&self, input: ArtifactInput<'_>) -> Result<Program> {
        self.load_with_cancel(input, &CancellationToken::default())
    }

    /// Use one token through acquisition, graph verification and linking.
    pub fn load_with_cancel(
        &self,
        input: ArtifactInput<'_>,
        cancel: &CancellationToken,
    ) -> Result<Program> {
        let inner = self.0.engine.link(input.verify(cancel)?, cancel)?;
        Ok(Program {
            inner,
            limits: self.0.limits,
            #[cfg(feature = "source")]
            replay: None,
        })
    }

    /// Load package or application bytes without additional dependency inputs.
    pub fn load_bytes(&self, bytes: &[u8]) -> Result<Program> {
        self.load(ArtifactInput::bytes(bytes))
    }

    /// Verify and link borrowed bytes with cooperative cancellation.
    pub fn load_bytes_with_cancel(
        &self,
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<Program> {
        self.load_with_cancel(ArtifactInput::bytes(bytes), cancel)
    }

    /// Load a single package or application file without searching for dependencies.
    pub fn load_file(&self, path: impl AsRef<Path>) -> Result<Program> {
        self.load(ArtifactInput::file(&path))
    }

    /// Read, verify and link a file using one cancellation token.
    pub fn load_file_with_cancel(
        &self,
        path: impl AsRef<Path>,
        cancel: &CancellationToken,
    ) -> Result<Program> {
        self.load_with_cancel(ArtifactInput::file(&path), cancel)
    }
}
