//! The Compact edition has one grammar for packages, applications and
//! installation images. Decoding a graph confers no execution authority.

pub(crate) mod archive;
pub(crate) mod decode;
mod encode;
pub(crate) mod io;
pub(crate) mod names;
pub(crate) mod patch;
mod relocation;
mod types;

#[cfg(test)]
#[path = "../tests/support/chapter_14.rs"]
pub(crate) mod chapter_14;
#[cfg(test)]
mod tests;

use self::{
    CompactCodecError as Error,
    archive::{Delivery, Input, emit},
};
use crate::{artifact::framing, program::CompactProgram, verify::VerifiedCompactProgram};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use thiserror::Error;

pub const MAGIC: [u8; 4] = *b"KBC2";
pub const ISA_VERSION: u16 = 2;
const COUNT: usize = u32::MAX as usize;

const WRAPPING: u32 = 1 << 31;
const SHORT: usize = u16::MAX as usize;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CompactCodecError {
    #[error("[V-FILE] not a compact KBC file")]
    BadMagic,
    #[error("[V-FILE] unsupported compact ISA version {0}")]
    UnsupportedIsa(u16),
    #[error("[V-FILE] compact KBC file has trailing bytes")]
    TrailingBytes,
    #[error("compact codec cancelled")]
    Cancelled,
    #[error("[V-UPDATE] patch predecessor does not match this publication")]
    Predecessor,
    #[error("[F7] compact KBC limit exceeded: {0}")]
    Limit(&'static str),
    /// The complete encoded signature exceeds F7, including repeated edges.
    /// The owner identifies the body, native import or interface declaration.
    #[error("[F7] expanded function type in `{name}` exceeds {limit} nodes", name = owner.name().unwrap_or("<anonymous>"))]
    SignatureLimit {
        owner: Box<DefinitionId>,
        limit: usize,
    },
    #[error("[V-FILE] invalid compact KBC record: {0}")]
    Invalid(&'static str),
    #[error("[B1] artifact dependency: {0}")]
    Dependency(String),
}

/// Encode one editable standalone package without verification. Project
/// closures with companions use the artifact package API.
pub fn encode(program: &CompactProgram, cancel: &CancellationToken) -> Result<Vec<u8>, Error> {
    let mut files = archive::encode(
        Input::Raw(program),
        Delivery::Package,
        archive::installed(),
        cancel,
    )?;
    require(
        files.len() == 1,
        "standalone encoding requires a single delivery",
    )?;
    framing::encode(files.remove(0).bytes, None, cancel)
}

/// Decode the editable graph of a complete file. Text is exposed only by
/// the verified artifact API.
pub fn decode(bytes: &[u8], cancel: &CancellationToken) -> Result<CompactProgram, Error> {
    let (delivery, _) = framing::decode(bytes)?;
    Ok(archive::decode(delivery, &[], archive::installed(), cancel)?.program)
}

pub(crate) fn fingerprint(
    program: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<u64, Error> {
    emit::fingerprint(program, cancel)
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), Error> {
    cancel.check().map_err(|_| Error::Cancelled)
}

fn limit(n: usize, max: usize, label: &'static str) -> Result<(), Error> {
    if n > max {
        Err(Error::Limit(label))
    } else {
        Ok(())
    }
}

fn require(test: bool, label: &'static str) -> Result<(), Error> {
    if test {
        Ok(())
    } else {
        Err(Error::Invalid(label))
    }
}
