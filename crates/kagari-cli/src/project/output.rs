//! Immutable project outputs, addressed by captured inputs and emitted content.
//!
//! This is output storage, not a pre-compilation cache: every request still checks
//! its current source and native inputs. Existing bytes are compared before reuse.

use crate::CliError;
use blake3::Hasher;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::{ArtifactKind, CompactArtifact};
use kagari_package::snapshot::ProgramInputs;
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Debug)]
pub(super) struct Product {
    pub name: String,
    pub path: PathBuf,
    pub dependencies: Vec<(String, PathBuf)>,
}

pub(super) fn build(
    workspace: &Path,
    output: Option<&Path>,
    inputs: &ProgramInputs,
    root_fingerprint: &str,
    artifact: &CompactArtifact,
    kind: ArtifactKind,
    cancel: &CancellationToken,
) -> Result<Product, CliError> {
    let mut dependencies = Vec::new();
    let bytes = match kind {
        ArtifactKind::Application => artifact
            .to_application_bytes(cancel)
            .map_err(|error| CliError::message(1, error.to_string()))?,
        ArtifactKind::Package => {
            // A package may be needed by multiple roots with different generic
            // instantiations. Reuse only identical products, not just matching IDs.
            let packages = artifact
                .to_packages(cancel)
                .map_err(|error| CliError::message(1, error.to_string()))?;
            let captured: BTreeMap<_, _> = inputs
                .packages()
                .iter()
                .map(|(selection, package)| {
                    (
                        selection.family.package_id().as_str().to_owned(),
                        (selection.family.name(), package.fingerprint()),
                    )
                })
                .collect();
            let mut packages = packages.into_iter();
            let root = packages
                .next()
                .filter(|package| {
                    package.root && package.id == inputs.root().family.package_id().as_str()
                })
                .ok_or_else(|| CliError::message(1, "missing selected root in bytecode output"))?;
            for package in packages {
                let &(name, fingerprint) = captured.get(&package.id).ok_or_else(|| {
                    CliError::message(1, "bytecode dependency outside captured project")
                })?;
                let path = publish(workspace, fingerprint, &package.bytes, kind)?;
                dependencies.push((name.to_owned(), path));
            }
            root.bytes
        }
    };
    let path = if let Some(path) = output {
        fs::write(path, bytes).map_err(io_error)?;
        path.to_owned()
    } else {
        publish(workspace, root_fingerprint, &bytes, kind)?
    };
    Ok(Product {
        name: inputs.root().family.name().to_owned(),
        path,
        dependencies,
    })
}

fn publish(
    workspace: &Path,
    input_fingerprint: &str,
    bytes: &[u8],
    kind: ArtifactKind,
) -> Result<PathBuf, CliError> {
    let mut hash = Hasher::new_derive_key("kagari project output v1");
    hash.update(input_fingerprint.as_bytes());
    hash.update(bytes);
    let directory = workspace.join("target/kagari/programs");
    fs::create_dir_all(&directory).map_err(io_error)?;
    let target = directory.join(format!("{}.{}", hash.finalize().to_hex(), kind.extension()));
    match matches_file(&target, bytes) {
        Ok(true) => return Ok(target),
        Ok(false) => {
            return Err(CliError::message(
                1,
                "project output content differs from its identity",
            ));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(io_error(error)),
    }
    let (temporary, mut file) = temporary(&directory)?;
    file.write_all(bytes).map_err(io_error)?;
    file.sync_all().map_err(io_error)?;
    drop(file);
    match fs::hard_link(&temporary.0, &target) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            if !matches_file(&target, bytes).map_err(io_error)? {
                return Err(CliError::message(
                    1,
                    "concurrent project output differs from its identity",
                ));
            }
        }
        Err(error) => return Err(io_error(error)),
    }
    Ok(target)
}

fn matches_file(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let file = File::open(path)?;
    if file.metadata()?.len() != bytes.len() as u64 {
        return Ok(false);
    }
    // Bound reads even if another process replaces or extends a damaged product.
    let mut previous = Vec::new();
    file.take(bytes.len() as u64 + 1)
        .read_to_end(&mut previous)?;
    Ok(previous == bytes)
}

fn temporary(directory: &Path) -> Result<(Temporary, File), CliError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..128 {
        let path = directory.join(format!(
            ".{}-{}.tmp",
            process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((Temporary(path), file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error(error)),
        }
    }
    Err(CliError::message(
        1,
        "cannot allocate temporary project output",
    ))
}

fn io_error(error: io::Error) -> CliError {
    CliError::message(1, format!("cannot publish project output: {error}"))
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
