//! Physical source names and diagnostics shared by strict filesystem captures.

use crate::{CompileResult, error::EmbeddingError};
use kagari_base::cancellation::CancellationToken;
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    modules::{ModuleDiscovery, SourceInput, SourceText},
};
use kagari_source::presentation::{DiagnosticRecord, DiagnosticReport};
use std::collections::BTreeMap;

// Keep canonical keys for identity. The source database accepts ordinary
// drive paths, while Windows canonicalization returns verbatim paths.
pub(super) fn display_name(path: &str) -> &str {
    #[cfg(windows)]
    if let Some(drive) = path.strip_prefix(r"\\?\")
        && drive.as_bytes().get(1) == Some(&b':')
    {
        return drive;
    }
    path
}

pub(super) struct Sources<'a>(pub(super) &'a FilesystemSources);

impl SourceInput for Sources<'_> {
    fn read(
        &self,
        path: &str,
        max_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<SourceText>, PackageError> {
        let mut file = self.0.read(path, max_bytes, cancel)?;
        if let Some(file) = &mut file {
            file.origin = display_name(&file.origin).to_owned();
        }
        Ok(file)
    }
}

// Preserve typed acquisition errors. When discovery failed on syntax alone,
// keep all independent parser findings before consuming the strict capture.
pub(super) fn validate<'a>(
    discoveries: impl IntoIterator<Item = &'a ModuleDiscovery>,
    cancel: &CancellationToken,
) -> CompileResult<()> {
    let mut sources = BTreeMap::new();
    let mut records = Vec::new();
    for discovery in discoveries {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        if let Some(error) = discovery.errors().first() {
            return Err(error.clone().into());
        }
        for (source, diagnostics) in discovery.diagnostics() {
            sources.insert(source.id(), source);
            for diagnostic in diagnostics {
                cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
                records.push(DiagnosticRecord::from_diagnostic(diagnostic, source));
            }
        }
    }
    if records.is_empty() {
        return Ok(());
    }
    let report = DiagnosticReport::capture(records, |id| sources.get(&id).copied());
    Err(EmbeddingError::Diagnostics { report })
}
