//! Compiler-captured declaration anchors carried by canonical executable evidence.
//!
//! These facts bind optional text to a compiled product, not to a trusted author.
//! Replacing both executable evidence and text is outside this consistency guarantee.
use crate::source::AuthoredDeclaration;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        references::{DefinitionReferenceError, check_cancel},
    },
};
use std::collections::{HashMap, HashSet};

/// Physical origin and exact content captured before executable verification.
/// Display URI and content alone cannot identify a document across packages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceDocumentAnchor {
    pub modules: Vec<ModuleIdentity>,
    pub uri: String,
    pub byte_length: u32,
    pub fingerprint: [u8; 32],
}

/// Complete authored inventory collected once by the compiler, independent of bodies,
/// debug tables and retained text. IDs belong to the enclosing executable scope.
/// An absent manifest means source attachment is unsupported, not an empty inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceManifest {
    pub documents: Vec<SourceDocumentAnchor>,
    pub declarations: Vec<AuthoredDeclaration>,
}

impl SourceManifest {
    /// Validate scoped IDs, physical authorities and range bounds without a frontend.
    /// UTF-8 boundaries and actual content are checked when attaching retained text.
    pub fn validate(&self, cancel: &CancellationToken) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        let invalid = DefinitionReferenceError::InvalidContract;
        let limit = DefinitionReferenceError::LimitExceeded;
        u32::try_from(self.documents.len()).map_err(|_| limit)?;
        let mut origins = HashMap::new();
        for (index, document) in self.documents.iter().enumerate() {
            check_cancel(cancel)?;
            if document.uri.is_empty() || document.modules.is_empty() {
                return Err(invalid);
            }
            origins
                .try_reserve(document.modules.len())
                .map_err(|_| limit)?;
            for module in &document.modules {
                check_cancel(cancel)?;
                if !module.within_path_limit() {
                    return Err(limit);
                }
                if origins
                    .insert((module, &document.uri), (index, false))
                    .is_some()
                {
                    return Err(invalid);
                }
            }
        }
        let mut declarations = HashSet::new();
        declarations
            .try_reserve(self.declarations.len())
            .map_err(|_| limit)?;
        for declaration in &self.declarations {
            check_cancel(cancel)?;
            let document = self
                .documents
                .get(declaration.document as usize)
                .ok_or(DefinitionReferenceError::InvalidContract)?;
            let owner = declaration.declaration.module();
            let (index, used) = origins.get_mut(&(owner, &document.uri)).ok_or(invalid)?;
            if *index != declaration.document as usize
                || !declarations.insert(&declaration.declaration)
                || declaration.range.start >= declaration.range.end
                || declaration.range.end > document.byte_length as usize
            {
                return Err(invalid);
            }
            *used = true;
        }
        if origins.values().any(|(_, used)| !used) {
            return Err(invalid);
        }
        Ok(())
    }
}
