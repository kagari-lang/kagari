//! `KBCE`, two little-endian `u32` section lengths, then `KBC2` and optional
//! fixed-integer source records. A zero source length means stripped. Neither
//! framing nor source records are part of the executable fingerprint.

use super::{
    CompactArtifactError, check_cancel,
    source::{self, Inventory},
};
use crate::compact::wire::{CompactCodecError, MAX_FILE_BYTES};
use bincode::{DefaultOptions, Error as BinError, ErrorKind as BinErrorKind, Options};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::source::{SourcePackage, wire::SourcePackageRecord};
use std::io::{self, Error as IoError, ErrorKind, Read, Write};

const MAGIC: [u8; 4] = *b"KBCE";
const HEADER_BYTES: usize = 12;

pub(super) fn check_size(executable: usize, source: usize) -> Result<(), CompactCodecError> {
    if HEADER_BYTES
        .saturating_add(executable)
        .saturating_add(source)
        > MAX_FILE_BYTES
    {
        return Err(CompactCodecError::Limit("artifact bytes"));
    }
    Ok(())
}

pub(super) fn encode(
    executable: &[u8],
    package: Option<&SourcePackage>,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, CompactArtifactError> {
    check_size(executable.len(), 0)?;
    let mut out = Writer {
        bytes: Vec::with_capacity(HEADER_BYTES + executable.len()),
        cancel,
    };
    check_cancel(cancel)?;
    out.bytes.extend_from_slice(&MAGIC);
    out.bytes
        .extend_from_slice(&(executable.len() as u32).to_le_bytes());
    out.bytes.extend_from_slice(&0u32.to_le_bytes());
    for chunk in executable.chunks(16 * 1024) {
        out.write_all(chunk)
            .map_err(|e| io_error(e.into(), cancel))?;
    }
    if let Some(package) = package {
        let encoding = source::encoding(&package.declarations, &package.executables, cancel)?;
        let record = SourcePackageRecord::encode(package, &encoding, cancel)?;
        let start = out.bytes.len();
        codec()
            .serialize_into(&mut out, &record)
            .map_err(|e| io_error(e, cancel))?;
        let length = (out.bytes.len() - start) as u32;
        out.bytes[8..HEADER_BYTES].copy_from_slice(&length.to_le_bytes());
    }
    check_cancel(cancel)?;
    Ok(out.bytes)
}

pub(super) fn decode(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), CompactCodecError> {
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
    inventory: &Inventory<'_>,
    cancel: &CancellationToken,
) -> Result<SourcePackage, CompactArtifactError> {
    let mut input = Reader { bytes, cancel };
    let record: SourcePackageRecord = codec()
        .with_limit(bytes.len() as u64)
        .deserialize_from(&mut input)
        .map_err(|e| io_error(e, cancel))?;
    if !input.bytes.is_empty() {
        return Err(CompactCodecError::TrailingBytes.into());
    }
    let encoding = source::encoding(
        &inventory.manifest.declarations,
        &inventory.executables,
        cancel,
    )?;
    let decoding = encoding.table.decode().map_err(source::definition_error)?;
    Ok(record.decode(&decoding, cancel)?)
}

fn codec() -> impl Options {
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
}

struct Reader<'a, 'c> {
    bytes: &'a [u8],
    cancel: &'c CancellationToken,
}

impl Read for Reader<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        poll_io(self.cancel)?;
        self.bytes.read(buf)
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> io::Result<()> {
        poll_io(self.cancel)?;
        self.bytes.read_exact(buf)
    }
}

struct Writer<'a> {
    bytes: Vec<u8>,
    cancel: &'a CancellationToken,
}

impl Write for Writer<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        poll_io(self.cancel)?;
        if bytes.len() > MAX_FILE_BYTES - self.bytes.len() {
            return Err(ErrorKind::FileTooLarge.into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn io_error(error: BinError, cancel: &CancellationToken) -> CompactCodecError {
    if let Err(cancelled) = check_cancel(cancel) {
        return cancelled;
    }
    if matches!(&*error, BinErrorKind::Io(io) if io.kind() == ErrorKind::FileTooLarge) {
        return CompactCodecError::Limit("artifact bytes");
    }
    error.into()
}

fn poll_io(cancel: &CancellationToken) -> io::Result<()> {
    // Interrupted would be retried by Read/Write instead of cancelling.
    check_cancel(cancel).map_err(IoError::other)
}
