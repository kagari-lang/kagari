//! Bounded streaming of the compact framing and shared bincode records.

mod read;
mod write;

use super::{Error, MAX_FILE_BYTES, bounds::Bounds, check_cancel};
use bincode::{
    DefaultOptions, ErrorKind::InvalidUtf8Encoding, Options, Result as BinResult,
    de::read::BincodeRead,
};
use kagari_base::{cancellation::CancellationToken, identity::wire::PortableDefinitionTable};
use serde::{
    Serialize,
    de::{DeserializeOwned, Visitor},
};
use std::io::{Error as IoError, ErrorKind, Read, Result as IoResult, Write};

fn codec() -> impl Options {
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
}

pub(super) struct Input<'a, 'c> {
    packed: bool,
    pub(super) bytes: &'a [u8],
    pub(super) cancel: &'c CancellationToken,
}

impl<'a, 'c> Input<'a, 'c> {
    pub(super) fn new(bytes: &'a [u8], cancel: &'c CancellationToken) -> Self {
        Self {
            bytes,
            cancel,
            packed: false,
        }
    }

    pub(super) fn packed(bytes: &'a [u8], cancel: &'c CancellationToken) -> Self {
        Self {
            bytes,
            cancel,
            packed: true,
        }
    }

    pub(super) fn is_packed(&self) -> bool {
        self.packed
    }

    pub(super) fn definitions(&mut self) -> Result<PortableDefinitionTable, Error> {
        let start = self.bytes.len();
        let table = self.record()?;
        check_expanded_names(&table, start - self.bytes.len(), self.cancel)?;
        Ok(table)
    }

    pub(super) fn bytes(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let result = self.take_bytes(count);
        check_cancel(self.cancel)?;
        Ok(result?)
    }

    fn take_bytes(&mut self, count: usize) -> IoResult<&'a [u8]> {
        poll(self.cancel)?;
        let (taken, rest) = self
            .bytes
            .split_at_checked(count)
            .ok_or(ErrorKind::UnexpectedEof)?;
        self.bytes = rest;
        Ok(taken)
    }

    pub(super) fn count(
        &mut self,
        bounds: &mut Bounds,
        max: usize,
        label: &'static str,
    ) -> Result<usize, Error> {
        let count = self.record::<u32>()? as usize;
        bounds.records(count, max, label)?;
        Ok(count)
    }

    pub(super) fn records<T>(
        &mut self,
        bounds: &mut Bounds,
        max: usize,
        label: &'static str,
        mut read: impl FnMut(&mut Self) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        let count = self.count(bounds, max, label)?;
        let mut values = Vec::new();
        for _ in 0..count {
            values.push(read(self)?);
        }
        Ok(values)
    }

    pub(super) fn record<T: DeserializeOwned>(&mut self) -> Result<T, Error> {
        let result = if self.packed {
            T::deserialize(&mut *self)
        } else {
            codec()
                .with_limit(self.bytes.len() as u64)
                .deserialize_from_custom(&mut *self)
        };
        check_cancel(self.cancel)?;
        Ok(result?)
    }
}

impl Read for Input<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> IoResult<usize> {
        let count = buf.len().min(self.bytes.len());
        self.read_exact(&mut buf[..count])?;
        Ok(count)
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> IoResult<()> {
        buf.copy_from_slice(self.take_bytes(buf.len())?);
        Ok(())
    }
}

impl<'a> BincodeRead<'a> for &mut Input<'a, '_> {
    fn forward_read_str<V: Visitor<'a>>(&mut self, len: usize, visitor: V) -> BinResult<V::Value> {
        let text = str::from_utf8(self.take_bytes(len)?).map_err(InvalidUtf8Encoding)?;
        visitor.visit_borrowed_str(text)
    }

    fn get_byte_buffer(&mut self, len: usize) -> BinResult<Vec<u8>> {
        Ok(self.take_bytes(len)?.to_vec())
    }

    fn forward_read_bytes<V: Visitor<'a>>(
        &mut self,
        len: usize,
        visitor: V,
    ) -> BinResult<V::Value> {
        visitor.visit_borrowed_bytes(self.take_bytes(len)?)
    }
}

pub(super) struct Output<'c> {
    packed: bool,
    hash: Option<(u64, usize)>,
    pub(super) bytes: Vec<u8>,
    pub(super) cancel: &'c CancellationToken,
}

impl<'c> Output<'c> {
    pub(super) fn new(cancel: &'c CancellationToken) -> Self {
        Self {
            bytes: Vec::new(),
            cancel,
            packed: false,
            hash: None,
        }
    }

    pub(super) fn packed(cancel: &'c CancellationToken) -> Self {
        Self {
            packed: true,
            ..Self::new(cancel)
        }
    }

    pub(super) fn fingerprint(cancel: &'c CancellationToken) -> Self {
        Self {
            hash: Some((
                hash_bytes(0xcbf29ce484222325, b"kagari-compact-executable-v2\0"),
                0,
            )),
            ..Self::new(cancel)
        }
    }

    pub(super) fn digest(&self) -> (u64, usize) {
        self.hash.expect("fingerprint writer")
    }

    pub(super) fn is_packed(&self) -> bool {
        self.packed
    }

    fn position(&self) -> usize {
        self.hash.map_or(self.bytes.len(), |(_, len)| len)
    }

    pub(super) fn bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let result = self.write_all(bytes);
        check_cancel(self.cancel)?;
        Ok(result?)
    }

    pub(super) fn record(&mut self, value: &impl Serialize) -> Result<(), Error> {
        let result = value.serialize(&mut *self);
        check_cancel(self.cancel)?;
        Ok(result?)
    }

    pub(super) fn records<T>(
        &mut self,
        values: &[T],
        mut write: impl FnMut(&mut Self, &T) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.record(&(values.len() as u32))?;
        for value in values {
            write(self, value)?;
        }
        Ok(())
    }

    pub(super) fn definitions(&mut self, value: &PortableDefinitionTable) -> Result<(), Error> {
        let start = self.position();
        self.record(value)?;
        check_expanded_names(value, self.position() - start, self.cancel)
    }
}

fn check_expanded_names(
    table: &PortableDefinitionTable,
    encoded_bytes: usize,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    if !table
        .within_expanded_name_limit(encoded_bytes, MAX_FILE_BYTES, cancel)
        .map_err(|_| Error::Cancelled)?
    {
        return Err(Error::Limit("expanded definition names"));
    }
    Ok(())
}

impl Write for Output<'_> {
    fn write(&mut self, bytes: &[u8]) -> IoResult<usize> {
        poll(self.cancel)?;
        if bytes.len() > MAX_FILE_BYTES - self.position() {
            return Err(ErrorKind::FileTooLarge.into());
        }
        if let Some((hash, len)) = &mut self.hash {
            for chunk in bytes.chunks(65536) {
                poll(self.cancel)?;
                *hash = hash_bytes(*hash, chunk);
            }
            *len += bytes.len();
        } else {
            self.bytes.extend_from_slice(bytes);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> IoResult<()> {
        Ok(())
    }
}

fn poll(cancel: &CancellationToken) -> IoResult<()> {
    // Interrupted is retried by Read/Write; cancellation must not be retried.
    cancel
        .check()
        .map_err(|_| IoError::other("compact codec cancelled"))
}

fn hash_bytes(seed: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(seed, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_fields_require_the_shortest_representation_in_their_declared_width() {
        let cancel = CancellationToken::default();
        let mut writer = Output::packed(&cancel);
        for n in [0, 127, 128, 16383, 16384, u32::MAX] {
            writer.record(&n).unwrap();
        }
        assert_eq!(
            writer.bytes,
            [
                0, 127, 128, 1, 255, 127, 128, 128, 1, 255, 255, 255, 255, 15
            ]
        );
        let mut input = Input::packed(&writer.bytes, &cancel);
        for n in [0, 127, 128, 16383, 16384, u32::MAX] {
            assert_eq!(input.record::<u32>().unwrap(), n);
        }
        assert!(input.bytes.is_empty());
        for bad in [&[0x80][..], &[0xff, 0], &[128, 128, 4], &[128, 128, 128, 1]] {
            assert!(Input::packed(bad, &cancel).record::<u16>().is_err());
        }
        assert!(Input::packed(&[2], &cancel).record::<Option<()>>().is_err());
        assert!(
            Input::packed(&[0xff, 0x7f], &cancel)
                .record::<Vec<u32>>()
                .is_err()
        );
    }

    #[test]
    fn dense_writer_follows_the_fixed_little_endian_schema() {
        let cancel = CancellationToken::default();
        let sample = (
            vec![i64::MIN, -1, 0, 42, i64::MAX],
            Some(("λ", true, u128::MAX)),
            f64::NEG_INFINITY,
        );
        let encoded = codec().serialize(&sample).unwrap();
        let mut out = Output::new(&cancel);
        out.record(&sample).unwrap();
        assert_eq!(out.bytes, encoded);
        let mut packed = Output::packed(&cancel);
        packed.record(&sample).unwrap();
        type Sample = (Vec<i64>, Option<(String, bool, u128)>, f64);
        let restored: Sample = Input::packed(&packed.bytes, &cancel).record().unwrap();
        assert_eq!(
            restored,
            (sample.0, Some(("λ".into(), true, u128::MAX)), sample.2)
        );
    }
}
