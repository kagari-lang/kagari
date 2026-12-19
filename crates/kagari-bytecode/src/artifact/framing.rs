//! The outer partition is mandatory. Only the optional attachment is lost
//! when the contents of a correctly framed SourceTail fail validation.

use crate::{
    program::sections::Diagnostics,
    source_package::{SourceDocument, SourcePackage},
    wire::{
        CompactCodecError, MAX_FILE_BYTES,
        io::{Budget, Input, Output, length_bytes},
    },
};
use kagari_base::cancellation::CancellationToken;

const MAGIC: [u8; 4] = *b"KBCE";
const HEADER_BYTES: usize = 12;

pub(super) fn source_size(source: &SourcePackage) -> usize {
    source
        .documents
        .iter()
        .fold(length_bytes(source.documents.len()), |size, doc| {
            size.saturating_add(length_bytes(doc.text.len()))
                .saturating_add(doc.text.len())
        })
}

fn check_size(executable: usize, source: usize) -> Result<(), CompactCodecError> {
    if HEADER_BYTES
        .saturating_add(executable)
        .saturating_add(source)
        > MAX_FILE_BYTES
    {
        return Err(CompactCodecError::Limit("artifact bytes"));
    }
    Ok(())
}

pub(crate) fn encode(
    executable: &[u8],
    package: Option<&SourcePackage>,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, CompactCodecError> {
    check_size(executable.len(), 0)?;
    let budget = Budget::default();
    let mut out = Output::new(cancel, &budget);
    out.bytes(&MAGIC)?;
    out.w(executable.len() as u32)?;
    out.w(0)?;
    out.bytes(executable)?;
    if let Some(package) = package {
        let start = out.bytes.len();
        out.count(package.documents.len())?;
        for doc in &package.documents {
            out.blob(doc.text.as_bytes())?;
        }
        let length = (out.bytes.len() - start) as u32;
        out.bytes[8..HEADER_BYTES].copy_from_slice(&length.to_le_bytes());
    }
    cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
    Ok(out.bytes)
}

pub(crate) fn decode(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), CompactCodecError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(CompactCodecError::Limit("artifact bytes"));
    }
    let bytes = bytes
        .strip_prefix(&MAGIC)
        .ok_or(CompactCodecError::BadMagic)?;
    let (executable, bytes) = length(bytes)?;
    let (source, bytes) = length(bytes)?;
    check_size(executable, source)?;
    let (executable, bytes) = bytes
        .split_at_checked(executable)
        .ok_or(CompactCodecError::Invalid("truncated executable section"))?;
    let (source, trailing) = bytes
        .split_at_checked(source)
        .ok_or(CompactCodecError::Invalid("truncated source section"))?;
    if !trailing.is_empty() {
        return Err(CompactCodecError::TrailingBytes);
    }
    Ok((executable, (!source.is_empty()).then_some(source)))
}

fn length(bytes: &[u8]) -> Result<(usize, &[u8]), CompactCodecError> {
    let (length, rest) = bytes
        .split_first_chunk::<4>()
        .ok_or(CompactCodecError::Invalid("truncated artifact header"))?;
    Ok((u32::from_le_bytes(*length) as usize, rest))
}

pub(super) fn decode_source(
    bytes: &[u8],
    manifest: &Diagnostics,
    fingerprint: u64,
    cancel: &CancellationToken,
) -> Result<SourcePackage, CompactCodecError> {
    let budget = Budget::default();
    let mut input = Input::new(bytes, cancel, &budget);
    if input.count(manifest.documents.len())? != manifest.documents.len() {
        return Err(CompactCodecError::Invalid("source document count"));
    }
    let mut documents = Vec::new();
    for anchor in &manifest.documents {
        cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
        let text = input.text()?;
        budget.owned(anchor.uri.len() + text.len())?;
        documents.push(SourceDocument {
            uri: anchor.uri.clone(),
            text: text.to_owned(),
        });
    }
    input.finish()?;
    Ok(SourcePackage {
        executable_fingerprint: fingerprint,
        documents,
    })
}
