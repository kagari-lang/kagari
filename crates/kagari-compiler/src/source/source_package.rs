//! Pair checked physical source with immutable compiler-captured declaration anchors.
use kagari_bytecode::{
    artifact::ArtifactFingerprint,
    program::verified::VerifiedBytecodeProgram,
    source_package::{SourcePackageError, VerifiedSourcePackage, executable_sources},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::references::{DefinitionReferenceError, check_cancel},
};
use kagari_contract::source::{
    AuthoredDeclaration, AuthoredKind, SourceDocument, SourcePackage, checked_text_fingerprint,
    manifest::{SourceDocumentAnchor, SourceManifest},
};
use kagari_hir::{
    compile_input::program::CheckedCompilation, source_inspection::collect_authored_sources,
    update_source::SourceBodyKind,
};

mod correspondence;

/// Retain exact definitions for a bytecode product of this checked source closure.
///
/// Includes unused/private/generic/named-local declarations. Generated bodies reuse
/// compiler-produced authored-owner edges, including foreign default placements.
/// Exact anchors captured before executable verification must match: equivalent
/// tokens alone cannot establish definition extents. No HIR is retained.
pub fn build_source_package(
    checked: &CheckedCompilation<'_>,
    bytecode: &VerifiedBytecodeProgram,
    cancel: &CancellationToken,
) -> Result<VerifiedSourcePackage, SourcePackageError> {
    check_cancel(cancel)?;
    if bytecode.program().update_evidence.source_manifest.is_none() {
        return Err(SourcePackageError::MissingManifest);
    }
    correspondence::validate(checked, bytecode, cancel)?;
    let (manifest, documents) = capture(checked, true, cancel)?;
    let package = SourcePackage {
        executable_fingerprint: ArtifactFingerprint::of_program(bytecode.program())?.0,
        documents,
        declarations: manifest.declarations,
        executables: executable_sources(bytecode, cancel)?,
    };
    VerifiedSourcePackage::validate(package, bytecode, cancel)
}

/// Capture complete anchors without copying source text.
///
/// Debug locations are captured independently. The executable contract still
/// permits artifacts without a source manifest.
pub(crate) fn build_source_manifest(
    checked: &CheckedCompilation<'_>,
    cancel: &CancellationToken,
) -> Result<SourceManifest, DefinitionReferenceError> {
    Ok(capture(checked, false, cancel)?.0)
}

fn capture(
    checked: &CheckedCompilation<'_>,
    retain_text: bool,
    cancel: &CancellationToken,
) -> Result<(SourceManifest, Vec<SourceDocument>), DefinitionReferenceError> {
    let index = collect_authored_sources(checked, cancel)?;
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
