//! Explicit source attachment leaves ordinary artifact constructors source-stripped.
use crate::{
    artifact::{ArtifactTables, ArtifactValidationError, KbcArtifact},
    source_package::{SourcePackageError, VerifiedSourcePackage, validate_records},
};
use kagari_common::{cancellation::CancellationToken, identity::references::check_cancel};

impl From<SourcePackageError> for ArtifactValidationError {
    fn from(error: SourcePackageError) -> Self {
        match error {
            SourcePackageError::Identity(error) => Self::Identity(error),
            error => Self::Source(error),
        }
    }
}

impl KbcArtifact {
    /// Attach a matching verified source package and refresh the bounded envelope.
    ///
    /// This is explicit export policy, independent of debug/MIR options. The returned
    /// editable artifact still requires normal validation when loaded.
    pub fn with_source_package(
        mut self,
        source: &VerifiedSourcePackage,
        cancel: &CancellationToken,
    ) -> Result<Self, ArtifactValidationError> {
        validate_records(source.records(), &self.program, cancel)?;
        self.source = Some(source.to_unverified());
        self.tables = ArtifactTables::with_metadata(
            &self.program,
            self.debug.as_ref(),
            self.signatures.as_ref(),
            self.portable_mir.as_ref(),
            self.source.as_ref(),
        );
        self.validate_resource_limits(cancel)?;
        self.header.content_hash = self.compute_content_hash()?;
        check_cancel(cancel)?;
        Ok(self)
    }
}
