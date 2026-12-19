//! Pair checked physical source with immutable compiler-captured declaration anchors.
use crate::source::{
    admission::CheckedCompilation,
    provenance::{AuthoredSourceIndex, collect_authored_sources, update::SourceBodyKind},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        references::{DefinitionReferenceError, check_cancel},
    },
};
use kagari_exec::source::{
    AuthoredDeclaration, AuthoredKind, checked_text_fingerprint,
    manifest::{SourceDocumentAnchor, SourceManifest},
};
use std::collections::HashSet;

/// Capture complete anchors without copying source text.
///
/// Debug locations are captured independently. The executable contract still
/// permits artifacts without a source manifest.
pub(crate) fn build_source_manifest(
    checked: &CheckedCompilation<'_>,
    selected: impl Fn(&ModuleIdentity) -> bool,
    cancel: &CancellationToken,
) -> Result<SourceManifest, DefinitionReferenceError> {
    let index = collect_authored_sources(checked, selected, cancel)?;
    manifest(&index, cancel)
}

pub(in crate::source) fn manifest(
    index: &AuthoredSourceIndex,
    cancel: &CancellationToken,
) -> Result<SourceManifest, DefinitionReferenceError> {
    let mut anchors = Vec::new();
    for document in &index.documents {
        check_cancel(cancel)?;
        anchors.push(SourceDocumentAnchor {
            modules: Vec::new(),
            uri: document.name().to_owned(),
            byte_length: u32::try_from(document.text().len())
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?,
            fingerprint: checked_text_fingerprint(document.text(), cancel)?,
        });
    }
    let mut declarations = Vec::new();
    let mut module_documents = HashSet::new();
    for record in &index.declarations {
        check_cancel(cancel)?;
        let kind = match record.kind {
            Some(SourceBodyKind::Function) => AuthoredKind::Function,
            Some(SourceBodyKind::AsyncFunction) => AuthoredKind::AsyncFunction,
            Some(SourceBodyKind::Native) => AuthoredKind::Native,
            Some(SourceBodyKind::Required) => AuthoredKind::Required,
            Some(SourceBodyKind::Constant) => AuthoredKind::Constant,
            Some(SourceBodyKind::StaticInitializer) => AuthoredKind::StaticInitializer,
            None => AuthoredKind::Declaration,
        };
        let module = record.declaration.module();
        let document = &mut anchors[record.document];
        if module_documents.insert((record.document, module)) {
            document.modules.push(module.clone());
        }
        declarations.push(AuthoredDeclaration {
            declaration: record.declaration.clone(),
            kind,
            document: u32::try_from(record.document)
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?,
            range: record.range,
            fingerprint: checked_text_fingerprint(
                &index.documents[record.document].text()[record.range.start..record.range.end],
                cancel,
            )?,
        });
    }
    Ok(SourceManifest {
        documents: anchors,
        declarations,
    })
}

#[cfg(test)]
mod tests;
