//! Pair checked physical source with immutable compiler-captured declaration anchors.
use crate::source::{
    admission::CheckedCompilation,
    provenance::{collect_authored_sources, update::SourceBodyKind},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        references::{DefinitionReferenceError, check_cancel},
    },
};
use kagari_exec::source::{
    AuthoredDeclaration, AuthoredKind, SourceDocument, checked_text_fingerprint,
    manifest::{SourceDocumentAnchor, SourceManifest},
};

/// Capture complete anchors without copying source text.
///
/// Debug locations are captured independently. The executable contract still
/// permits artifacts without a source manifest.
pub(crate) fn build_source_manifest(
    checked: &CheckedCompilation<'_>,
    selected: impl Fn(&ModuleIdentity) -> bool,
    cancel: &CancellationToken,
) -> Result<SourceManifest, DefinitionReferenceError> {
    Ok(capture(checked, selected, false, cancel)?.0)
}

fn capture(
    checked: &CheckedCompilation<'_>,
    selected: impl Fn(&ModuleIdentity) -> bool,
    retain_text: bool,
    cancel: &CancellationToken,
) -> Result<(SourceManifest, Vec<SourceDocument>), DefinitionReferenceError> {
    let index = collect_authored_sources(checked, selected, cancel)?;
    let mut anchors = Vec::new();
    for document in &index.documents {
        check_cancel(cancel)?;
        anchors.push(SourceDocumentAnchor {
            modules: Vec::new(),
            uri: document.name().to_owned(),
            byte_length: document.text().len() as u64,
            fingerprint: checked_text_fingerprint(document.text(), cancel)?,
        });
    }
    let mut declarations = Vec::new();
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
        if !document.modules.contains(module) {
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
    let manifest = SourceManifest {
        documents: anchors,
        declarations,
    };
    manifest.validate(cancel)?;
    let mut documents = Vec::new();
    if retain_text {
        for (anchor, source) in manifest.documents.iter().zip(&index.documents) {
            check_cancel(cancel)?;
            documents.push(SourceDocument {
                modules: anchor.modules.clone(),
                uri: anchor.uri.clone(),
                text: source.text().to_owned(),
                fingerprint: anchor.fingerprint,
            });
        }
    }
    Ok((manifest, documents))
}

#[cfg(test)]
mod tests;
