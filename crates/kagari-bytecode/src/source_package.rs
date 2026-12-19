//! Exact UTF-8 text in the order of the independently admitted debug documents.

use crate::program::{CompactProgram, Origin};
use kagari_base::{
    cancellation::CancellationToken,
    identity::references::{DefinitionReferenceError, check_cancel},
};
use kagari_exec::source::{MAX_SOURCE_BYTES, checked_text_fingerprint};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourcePackageError {
    #[error("source package identity or resource error: {0}")]
    Identity(#[from] DefinitionReferenceError),
    #[error("source package does not match the executable product")]
    ExecutableMismatch,
    #[error("executable product has no debug document table")]
    MissingManifest,
    #[error("invalid source document identity, content or UTF-8 span boundary")]
    InvalidDocument,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceDocument {
    pub uri: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePackage {
    pub executable_fingerprint: u64,
    pub documents: Vec<SourceDocument>,
}

impl SourcePackage {
    pub(crate) fn validate(
        &self,
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), SourcePackageError> {
        check_cancel(cancel)?;
        let manifest = program
            .source_manifest
            .as_ref()
            .ok_or(SourcePackageError::MissingManifest)?;
        let invalid = SourcePackageError::InvalidDocument;
        if manifest.documents.len() != self.documents.len() {
            return Err(invalid);
        }
        let mut remaining = MAX_SOURCE_BYTES;
        for (doc, anchor) in self.documents.iter().zip(&manifest.documents) {
            check_cancel(cancel)?;
            remaining = remaining
                .checked_sub(doc.text.len())
                .ok_or(DefinitionReferenceError::LimitExceeded)?;
            if doc.uri != anchor.uri
                || doc.text.len() != anchor.byte_length as usize
                || checked_text_fingerprint(&doc.text, cancel)? != anchor.fingerprint
            {
                return Err(invalid);
            }
        }
        for body in &program.functions {
            for point in &body.debug.origins {
                check_cancel(cancel)?;
                if let Origin::Source { file, span } = &point.origin
                    && !self.documents.get(*file as usize).is_some_and(|doc| {
                        doc.text.is_char_boundary(span.start as usize)
                            && doc.text.is_char_boundary(span.end as usize)
                    })
                {
                    return Err(invalid);
                }
            }
        }
        Ok(())
    }
}
