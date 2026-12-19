//! The outer partition is mandatory. Only the optional attachment is lost
//! when the contents of a correctly framed SourceTail fail validation.

use crate::{
    program::sections::Diagnostics,
    source_package::{SourceDocument, SourcePackage},
    wire::{
        CompactCodecError,
        io::{Budget, Input, Output, length_bytes, reserve},
    },
};
use kagari_base::cancellation::CancellationToken;

const MAGIC: [u8; 4] = *b"KBCE";
pub(super) const HEADER_BYTES: u64 = 12;

fn source_size(source: &SourcePackage) -> Result<u32, CompactCodecError> {
    let size = source
        .documents
        .iter()
        .try_fold(length_bytes(source.documents.len()), |size, doc| {
            size.checked_add(length_bytes(doc.text.len()))?
                .checked_add(doc.text.len())
        })
        .ok_or(CompactCodecError::Limit("source section length"))?;
    u32::try_from(size).map_err(|_| CompactCodecError::Limit("source section length"))
}

pub(crate) fn encode(
    mut executable: Vec<u8>,
    package: Option<&SourcePackage>,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, CompactCodecError> {
    let length = u32::try_from(executable.len())
        .map_err(|_| CompactCodecError::Limit("delivery section length"))?;
    let source_length = package.map(source_size).transpose()?.unwrap_or(0);
    cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
    let header = HEADER_BYTES as usize;
    let extra = header
        .checked_add(source_length as usize)
        .ok_or(CompactCodecError::Limit("envelope storage"))?;
    reserve(&mut executable, extra)?;
    let end = executable.len() + header;
    executable.resize(end, 0);
    executable.copy_within(..end - header, header);
    executable[..4].copy_from_slice(&MAGIC);
    executable[4..8].copy_from_slice(&length.to_le_bytes());
    executable[8..header].copy_from_slice(&source_length.to_le_bytes());
    let mut out = Output {
        bytes: executable,
        cancel,
    };
    if let Some(package) = package {
        out.count(package.documents.len())?;
        for doc in &package.documents {
            out.blob(doc.text.as_bytes())?;
        }
    }
    cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
    Ok(out.bytes)
}

pub(crate) fn decode(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), CompactCodecError> {
    let bytes = bytes
        .strip_prefix(&MAGIC)
        .ok_or(CompactCodecError::BadMagic)?;
    let (executable, bytes) = length(bytes)?;
    let (source, bytes) = length(bytes)?;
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
    let budget = Budget::new(bytes.len());
    let mut input = Input::new(bytes, cancel, &budget);
    if input.count(manifest.documents.len())? != manifest.documents.len() {
        return Err(CompactCodecError::Invalid("source document count"));
    }
    let mut documents = Vec::new();
    for anchor in &manifest.documents {
        cancel.check().map_err(|_| CompactCodecError::Cancelled)?;
        let text = input.text()?;
        budget.owned(anchor.uri.len())?;
        reserve(&mut documents, 1)?;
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
