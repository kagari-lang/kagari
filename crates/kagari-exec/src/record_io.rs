//! Fallible sinks for record producers. The enclosing format owns its byte limit.

use std::io::{self, Error, Write};

/// Append to an existing record, counting its header toward the total.
pub struct Buffer<'a> {
    bytes: &'a mut Vec<u8>,
    limit: usize,
}

impl<'a> Buffer<'a> {
    pub fn new(bytes: &'a mut Vec<u8>, limit: usize) -> Self {
        Self { bytes, limit }
    }
}

impl Write for Buffer<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(Error::other("record byte limit exceeded"));
        }
        self.bytes.try_reserve(data.len()).map_err(Error::other)?;
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Compare an emitted projection to its input without materializing a second copy.
/// A mismatch is sticky. Check `matches` after the complete projection.
pub struct Comparison<'a>(Option<&'a [u8]>);

impl<'a> Comparison<'a> {
    pub fn new(expected: &'a [u8]) -> Self {
        Self(Some(expected))
    }

    pub fn matches(self) -> bool {
        self.0 == Some(&[])
    }
}

impl Write for Comparison<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0 = self.0.and_then(|remaining| remaining.strip_prefix(data));
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
