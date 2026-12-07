//! Bounded streaming of the compact framing and shared bincode records.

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
use std::{
    io::{Error as IoError, ErrorKind, Read, Result as IoResult, Write},
    mem::size_of,
};

fn codec() -> impl Options {
    DefaultOptions::new()
        .with_fixint_encoding()
        .with_little_endian()
}

pub(super) struct Input<'a, 'c> {
    pub(super) bytes: &'a [u8],
    pub(super) cancel: &'c CancellationToken,
    definition_cost: Option<DefinitionReadCost>,
}

#[derive(Default)]
struct DefinitionReadCost {
    fixed_bytes: usize,
    longest_symbol: usize,
}

impl<'a, 'c> Input<'a, 'c> {
    pub(super) fn new(bytes: &'a [u8], cancel: &'c CancellationToken) -> Self {
        Self {
            bytes,
            cancel,
            definition_cost: None,
        }
    }

    pub(super) fn definitions(&mut self) -> Result<PortableDefinitionTable, Error> {
        self.definition_cost = Some(DefinitionReadCost::default());
        let table = self.record();
        let cost = self
            .definition_cost
            .take()
            .expect("definition reader tracked cost");
        let table = table?;
        // Materializing each definition can copy its symbol, even when many
        // nodes share one dictionary string on disk. Count at least one fixed
        // u32 tag per node, conservatively including other fixed fields too.
        let node_upper_bound = cost.fixed_bytes / size_of::<u32>();
        if node_upper_bound.saturating_mul(cost.longest_symbol) > MAX_FILE_BYTES {
            return Err(Error::Limit("expanded definition names"));
        }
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
        let result = codec()
            .with_limit(self.bytes.len() as u64)
            .deserialize_from_custom(&mut *self);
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
        if let Some(cost) = &mut self.definition_cost {
            cost.fixed_bytes += buf.len();
        }
        Ok(())
    }
}

impl<'a> BincodeRead<'a> for &mut Input<'a, '_> {
    fn forward_read_str<V: Visitor<'a>>(&mut self, len: usize, visitor: V) -> BinResult<V::Value> {
        let text = str::from_utf8(self.take_bytes(len)?).map_err(InvalidUtf8Encoding)?;
        visitor.visit_borrowed_str(text)
    }

    fn get_byte_buffer(&mut self, len: usize) -> BinResult<Vec<u8>> {
        let bytes = self.take_bytes(len)?;
        if let Some(cost) = &mut self.definition_cost {
            cost.longest_symbol = cost.longest_symbol.max(len);
        }
        Ok(bytes.to_vec())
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
    pub(super) bytes: Vec<u8>,
    pub(super) cancel: &'c CancellationToken,
}

impl Output<'_> {
    pub(super) fn bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let result = self.write_all(bytes);
        check_cancel(self.cancel)?;
        Ok(result?)
    }

    pub(super) fn record(&mut self, value: &impl Serialize) -> Result<(), Error> {
        let result = codec().serialize_into(&mut *self, value);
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
        let start = self.bytes.len();
        self.record(value)?;
        Input::new(&self.bytes[start..], self.cancel).definitions()?;
        Ok(())
    }

    // Keep readback for shared records whose encode paths do not guarantee all
    // reader bounds. Those bounds belong to the owner codecs, not compact framing.
    pub(super) fn owner<T: Serialize + DeserializeOwned>(&mut self, value: T) -> Result<(), Error> {
        let start = self.bytes.len();
        self.record(&value)?;
        drop(value);
        let mut readback = Input::new(&self.bytes[start..], self.cancel);
        let _: T = readback.record()?;
        if !readback.bytes.is_empty() {
            return Err(Error::Invalid("inconsistent owner record framing"));
        }
        Ok(())
    }
}

impl Write for Output<'_> {
    fn write(&mut self, bytes: &[u8]) -> IoResult<usize> {
        poll(self.cancel)?;
        if bytes.len() > MAX_FILE_BYTES - self.bytes.len() {
            return Err(ErrorKind::FileTooLarge.into());
        }
        self.bytes.extend_from_slice(bytes);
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
