//! P2–P3. Read against one pinned publication. Only Core contributes to
//! the step digest, in its original expanded order, before linking.

#[cfg(test)]
mod tests;

use super::{
    Error, ISA_VERSION, MAGIC,
    archive::{
        emit::{self, Canonical},
        manifest,
    },
    check_cancel,
    decode::Reader,
    encode::Writer,
    io::{Budget, Input, Output, reserve},
    types::Pool,
};
use crate::{
    patch::{Error as PatchError, Function, Patch},
    program::{CompactFunction, Origin},
    verify::{self, Record, VerifiedCompactProgram, VerifyError},
    word::DecodedInstruction,
};
use blake3::Hasher;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::source::checked_text_fingerprint;

/// Parallel to Core.functions, including an empty row for each reference.
pub(super) type Decoded = Vec<Vec<DecodedInstruction>>;

pub(super) fn instructions(
    index: usize,
    body: &CompactFunction,
    cancel: &CancellationToken,
) -> Result<Vec<DecodedInstruction>, VerifyError> {
    verify::decode_body(body, cancel).map_err(|err| err.at(Record::Function(index)))
}

/// Validate either form's attachment once against its supplied maps. A bad
/// attachment never invalidates an otherwise usable offset map.
pub(crate) fn check_source(patch: &mut Patch, cancel: &CancellationToken) -> Result<(), Error> {
    let Some(texts) = patch.source_text.take() else {
        return Ok(());
    };
    let Some(manifest) = &patch.source_manifest else {
        return Ok(());
    };
    if manifest.documents.len() != texts.len() {
        return Ok(());
    }
    for (text, document) in texts.iter().zip(&manifest.documents) {
        if text.len() != document.byte_length as usize
            || checked_text_fingerprint(text, cancel).map_err(|_| Error::Cancelled)?
                != document.fingerprint
        {
            return Ok(());
        }
    }
    for body in patch.functions.iter().filter_map(Function::body) {
        check_cancel(cancel)?;
        for point in &body.debug.origins {
            check_cancel(cancel)?;
            if let Origin::Source { file, span } = &point.origin
                && !texts
                    .get(*file as usize)
                    .is_some_and(|text| text.get(span.start as usize..span.end as usize).is_some())
            {
                return Ok(());
            }
        }
    }
    patch.source_text = Some(texts);
    Ok(())
}

pub(crate) fn base(
    verified: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<[u8; 32], Error> {
    emit::canonical(Canonical::Publication(verified), cancel)
}

/// A full native replacement is a publication step even when its canonical
/// bytecode is unchanged. Bind the predecessor to prevent an ABA match.
pub(crate) fn replacement(
    predecessor: [u8; 32],
    verified: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<[u8; 32], Error> {
    let mut hash = Hasher::new_derive_key("kagari compact native publication step");
    hash.update(&predecessor);
    hash.update(&base(verified, cancel)?);
    Ok(hash.finalize().into())
}

fn digest(
    core: &[u8],
    predecessor: [u8; 32],
    cancel: &CancellationToken,
) -> Result<[u8; 32], Error> {
    let mut hash = Hasher::new_derive_key("kagari compact publication step");
    hash.update(&predecessor);
    hash.update(&MAGIC);
    hash.update(&ISA_VERSION.to_le_bytes());
    for chunk in core.chunks(64 * 1024) {
        check_cancel(cancel)?;
        hash.update(chunk);
    }
    Ok(hash.finalize().into())
}

pub(crate) fn step(
    patch: &Patch,
    predecessor: [u8; 32],
    cancel: &CancellationToken,
) -> Result<([u8; 32], Decoded), PatchError> {
    check_cancel(cancel)?;
    let mut pool = Pool::new(patch.modules.iter().map(|part| &part.module), cancel)?;
    let mut decoded = Vec::new();
    reserve(&mut decoded, patch.functions.len())?;
    for (index, function) in patch.functions.iter().enumerate() {
        check_cancel(cancel)?;
        decoded.push(match function.body() {
            Some(body) => instructions(index, body, cancel)?,
            None => Vec::new(),
        });
    }
    let core = Writer::core(patch, &mut pool, Some(&decoded), cancel)?;
    Ok((digest(&core, predecessor, cancel)?, decoded))
}

pub(crate) fn encode(
    patch: &Patch,
    predecessor: [u8; 32],
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Error> {
    check_cancel(cancel)?;
    let mut pool = Pool::new(patch.modules.iter().map(|part| &part.module), cancel)?;
    let mut output = Output::new(cancel);
    output.bytes(&predecessor)?;
    output.bytes(&MAGIC)?;
    output.bytes(&ISA_VERSION.to_le_bytes())?;
    manifest::pack_blocks(&Writer::core(patch, &mut pool, None, cancel)?, &mut output)?;
    manifest::pack_blocks(&Writer::attachments(patch, &pool, cancel)?, &mut output)?;
    Ok(output.bytes)
}

pub(crate) fn decode(
    bytes: &[u8],
    predecessor: [u8; 32],
    cancel: &CancellationToken,
) -> Result<(Patch, [u8; 32], Decoded), PatchError> {
    check_cancel(cancel)?;
    let budget = Budget::new(bytes.len());
    let mut input = Input::new(bytes, cancel, &budget);
    if input.fixed::<32>()? != predecessor {
        return Err(Error::Predecessor.into());
    }
    manifest::prefix(&mut input)?;
    let mut core = Vec::new();
    manifest::read_blocks(&mut input, &mut core)?;
    let mut tools = Vec::new();
    manifest::read_blocks(&mut input, &mut tools)?;
    input.finish()?;
    let (patch, decoded) = Reader::patch(&core, &tools, cancel)?;
    Ok((patch, digest(&core, predecessor, cancel)?, decoded))
}
