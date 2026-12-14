//! Bounded local inputs shared by bytecode execution and offline inspection.

use crate::CliError;
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifactError, MAX_DEPENDENCIES},
    wire::{CompactCodecError, MAX_FILE_BYTES},
};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Error, ErrorKind, Read},
    path::{Path, PathBuf},
};

pub(crate) struct Artifacts {
    pub(crate) root: Vec<u8>,
    kind: ArtifactKind,
    packages: Vec<Vec<u8>>,
}

impl Artifacts {
    pub(crate) fn read(path: &Path, dependencies: &[PathBuf]) -> Result<Self, CliError> {
        if dependencies.len() > MAX_DEPENDENCIES {
            return Err(CliError::message(
                2,
                format!("too many --dep inputs (maximum {MAX_DEPENDENCIES})"),
            ));
        }
        let mut remaining = MAX_FILE_BYTES;
        let (kind, root) = read_checked(path, &mut remaining)?;
        if kind == ArtifactKind::Application && !dependencies.is_empty() {
            return Err(CliError::message(
                2,
                "cannot supplement a .kapp application with --dep",
            ));
        }
        let mut packages = Vec::with_capacity(dependencies.len());
        for dependency in dependencies {
            let (kind, bytes) = read_checked(dependency, &mut remaining)?;
            if kind != ArtifactKind::Package {
                return Err(CliError::message(2, "--dep requires a .kbc package"));
            }
            packages.push(bytes);
        }
        Ok(Self {
            root,
            kind,
            packages,
        })
    }

    pub(crate) fn dependencies(&self) -> Vec<&[u8]> {
        self.packages.iter().map(Vec::as_slice).collect()
    }

    pub(crate) fn diagnostic(&self, action: &str, error: CompactArtifactError) -> CliError {
        let hint = if self.kind == ArtifactKind::Package
            && matches!(
                error,
                CompactArtifactError::Codec(CompactCodecError::Dependency(_))
            ) {
            "\nUse the root file and pass each dependency from the same build with --dep PATH."
        } else {
            ""
        };
        CliError::message(
            1,
            format!(
                "cannot {action} Compact artifact: {}{hint}",
                error.to_string().escape_default()
            ),
        )
    }
}

fn read_checked(path: &Path, remaining: &mut usize) -> Result<(ArtifactKind, Vec<u8>), CliError> {
    let bytes = read_artifact(path, *remaining as u64)?;
    *remaining -= bytes.len();
    let label = || path.to_string_lossy().escape_default().to_string();
    let kind = ArtifactKind::detect(&bytes).map_err(|error| {
        CliError::message(
            1,
            format!(
                "invalid bytecode file \"{}\": {}",
                label(),
                error.to_string().escape_default()
            ),
        )
    })?;
    if path.extension() != Some(OsStr::new(kind.extension())) {
        return Err(CliError::message(
            1,
            format!(
                "bytecode header and suffix disagree for \"{}\": expected .{}",
                label(),
                kind.extension()
            ),
        ));
    }
    Ok((kind, bytes))
}

fn read_artifact(path: &Path, limit: u64) -> Result<Vec<u8>, CliError> {
    let read = || -> io::Result<Vec<u8>> {
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "expected a regular local bytecode file",
            ));
        }
        read_bounded(file, limit)
    };
    read().map_err(|error| {
        CliError::message(
            1,
            format!(
                "cannot read artifact \"{}\": {}",
                path.to_string_lossy().escape_default(),
                error.to_string().escape_default(),
            ),
        )
    })
}

fn read_bounded(reader: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("artifact exceeds remaining byte limit ({limit} bytes)"),
        ));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{read_artifact, read_bounded};
    use std::{
        io::{self, Cursor, Read},
        path::Path,
    };

    #[test]
    fn bounded_input_accepts_limit_and_consumes_only_one_sentinel() {
        const LIMIT: u64 = 32;
        for length in [0, 1, LIMIT as usize] {
            let input = vec![42; length];
            assert_eq!(read_bounded(input.as_slice(), LIMIT).unwrap(), input);
        }
        let mut input = Cursor::new(vec![42; LIMIT as usize + 16]);
        let error = read_bounded(&mut input, LIMIT).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(input.position(), LIMIT + 1);

        let mut endless = io::repeat(42);
        assert_eq!(
            read_bounded(&mut endless, LIMIT).unwrap_err().kind(),
            io::ErrorKind::InvalidData,
        );
    }

    struct ReadFailure;

    impl Read for ReadFailure {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("read failed"))
        }
    }

    #[test]
    fn bounded_input_preserves_reader_errors() {
        assert_eq!(
            read_bounded(ReadFailure, 32).unwrap_err().to_string(),
            "read failed",
        );
    }

    #[test]
    fn file_diagnostics_escape_control_and_unicode_format_characters() {
        // NUL makes this an invalid path on every supported platform.
        let error =
            read_artifact(Path::new("missing\0\n\u{1b}[31m\u{202e}\u{200d}.kbc"), 32).unwrap_err();
        assert_eq!(error.exit_code(), 1);
        assert!(
            error
                .to_string()
                .contains("missing\\u{0}\\n\\u{1b}[31m\\u{202e}\\u{200d}.kbc")
        );
        assert!(error.to_string().is_ascii());
        assert!(!error.to_string().contains('\n'));
    }
}
