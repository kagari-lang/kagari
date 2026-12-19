//! Detached method metadata shared by executable bodies and diagnostics.

use std::{ops::Range, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::{Origin, PcOrigin, sections::Document as SourceDocument};
use kagari_exec::exec_types::ConcreteFunctionIdentity;

use super::{LinkError, poll};

const MAX_SOURCE_URI_BYTES: usize = 4096;

/// An optional source anchor with a bounded URI and a UTF-8 byte span.
#[derive(Debug, Clone)]
pub struct ErrorSource {
    pub(crate) uri: Arc<str>,
    pub(crate) fingerprint: [u8; 32],
    pub(crate) span: Range<u32>,
}

#[derive(Debug)]
pub(crate) struct Document {
    uri: Arc<str>,
    pub(crate) fingerprint: [u8; 32],
}

/// Keep only bounded URI labels and fingerprints, indexed by verified file ID.
pub(super) fn documents(
    manifest: Vec<SourceDocument>,
    cancel: &CancellationToken,
) -> Result<Box<[Document]>, LinkError> {
    let mut labels = Vec::with_capacity(manifest.len());
    for source in manifest {
        poll(cancel)?;
        let end = source.uri.floor_char_boundary(MAX_SOURCE_URI_BYTES);
        labels.push(Document {
            uri: source.uri[..end].into(),
            fingerprint: source.fingerprint,
        });
    }
    Ok(labels.into())
}

/// The part of a linked image that can outlive executable code.
#[derive(Debug)]
pub(crate) struct ImageSymbols {
    pub(crate) image_id: u64,
    pub(crate) epoch: u64,
    pub(super) documents: Box<[Document]>,
}

#[derive(Debug)]
pub(crate) struct MethodVersion {
    pub(crate) function: Arc<ConcreteFunctionIdentity>,
    pub(crate) image: Arc<ImageSymbols>,
}

/// The prepared body and each captured frame share these immutable facts.
/// Keep direct slice access for instruction-level debug and trap lookups.
#[derive(Clone, Debug)]
pub(crate) struct MethodSymbols {
    pub(crate) version: Arc<MethodVersion>,
    pub(super) origins: Arc<[PcOrigin]>,
}

impl MethodSymbols {
    pub(crate) fn origin(&self, pc: usize) -> Option<&Origin> {
        let index = self
            .origins
            .binary_search_by_key(&pc, |entry| entry.pc as usize)
            .ok()?;
        Some(&self.origins[index].origin)
    }

    pub(crate) fn document(&self, file: u32) -> Option<&Document> {
        self.version.image.documents.get(file as usize)
    }

    pub(crate) fn source(&self, pc: usize) -> Option<ErrorSource> {
        let Origin::Source { file, span } = self.origin(pc)? else {
            return None;
        };
        let document = self.document(*file).expect("verified origin document");
        Some(ErrorSource {
            uri: Arc::clone(&document.uri),
            fingerprint: document.fingerprint,
            span: span.clone(),
        })
    }
}
