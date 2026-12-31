//! F1 primitive fields and checked allocation of their framed records.

use super::{COUNT, Error, check_cancel, limit, require};
use kagari_base::cancellation::CancellationToken;
use std::{cell::Cell, collections::HashSet, str, sync::Arc};

/// Byte count of a minimally encoded vector length (F1).
pub(crate) fn length_bytes(n: usize) -> usize {
    (usize::BITS - n.leading_zeros()).max(1).div_ceil(7) as usize
}

/// Allow ordinary data to grow with the independently framed input while
/// bounding the amplification from short references to copied dictionary data.
pub(crate) struct Budget {
    capacity: Cell<usize>,
    remaining: Cell<usize>,
}

impl Budget {
    const COPY_RATIO: usize = 256;

    pub(super) fn allowance(input: usize) -> usize {
        input.saturating_mul(Self::COPY_RATIO)
    }

    pub(crate) fn new(input: usize) -> Self {
        Self::from_allowance(Self::allowance(input))
    }

    pub(super) fn from_allowance(capacity: usize) -> Self {
        Self {
            capacity: Cell::new(capacity),
            remaining: Cell::new(capacity),
        }
    }

    pub(crate) fn credit(&self, input: usize) {
        let credit = Self::allowance(input);
        self.capacity
            .set(self.capacity.get().saturating_add(credit));
        self.remaining
            .set(self.remaining.get().saturating_add(credit));
    }

    pub(super) fn capacity(&self) -> usize {
        self.capacity.get()
    }

    pub(crate) fn independent(&self) -> Self {
        Self::from_allowance(self.capacity())
    }

    pub(crate) fn owned(&self, bytes: usize) -> Result<(), Error> {
        let remaining = self
            .remaining
            .get()
            .checked_sub(bytes)
            .ok_or(Error::Limit("dictionary reference expansion"))?;
        self.remaining.set(remaining);
        Ok(())
    }
}

pub(crate) struct Input<'a, 'c> {
    pub(crate) bytes: &'a [u8],
    pub(crate) cancel: &'c CancellationToken,
    pub(crate) budget: &'c Budget,
}

impl<'a, 'c> Input<'a, 'c> {
    pub(crate) fn new(bytes: &'a [u8], cancel: &'c CancellationToken, budget: &'c Budget) -> Self {
        Self {
            bytes,
            cancel,
            budget,
        }
    }

    pub(crate) fn finish(&self) -> Result<(), Error> {
        if self.bytes.is_empty() {
            Ok(())
        } else {
            Err(Error::TrailingBytes)
        }
    }

    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let (head, tail) = self
            .bytes
            .split_at_checked(n)
            .ok_or(Error::Invalid("truncated field"))?;
        self.bytes = tail;
        Ok(head)
    }

    pub(crate) fn fixed<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let (bytes, rest) = self
            .bytes
            .split_first_chunk()
            .ok_or(Error::Invalid("truncated fixed field"))?;
        self.bytes = rest;
        Ok(*bytes)
    }

    pub(crate) fn b(&mut self) -> Result<u8, Error> {
        Ok(self.fixed::<1>()?[0])
    }

    pub(crate) fn flag(&mut self) -> Result<bool, Error> {
        match self.b()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Invalid("invalid flag")),
        }
    }

    pub(crate) fn w(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.fixed()?))
    }

    pub(crate) fn q(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.fixed()?))
    }

    pub(crate) fn u(&mut self) -> Result<u32, Error> {
        let mut result = 0;
        for shift in [0, 7, 14, 21, 28] {
            let b = self.b()?;
            require(shift < 28 || b <= 0x0f, "overflowing unsigned LEB128")?;
            result |= u32::from(b & 0x7f) << shift;
            if b < 0x80 {
                require(shift == 0 || b != 0, "nonminimal unsigned LEB128")?;
                return Ok(result);
            }
        }
        Err(Error::Invalid("unterminated unsigned LEB128"))
    }

    pub(crate) fn short(&mut self) -> Result<u16, Error> {
        u16::try_from(self.u()?).map_err(|_| Error::Limit("16-bit operand"))
    }

    pub(crate) fn blob(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u()? as usize;
        self.take(n)
    }

    pub(crate) fn text(&mut self) -> Result<&'a str, Error> {
        str::from_utf8(self.blob()?).map_err(|_| Error::Invalid("invalid UTF-8"))
    }

    pub(super) fn strings(&mut self) -> Result<Vec<Arc<str>>, Error> {
        let mut unique = HashSet::new();
        self.list(COUNT, |input| {
            let value = input.text()?;
            unique
                .try_reserve(1)
                .map_err(|_| Error::Limit("allocation"))?;
            require(unique.insert(value), "duplicate graph string")?;
            Ok(Arc::from(value))
        })
    }

    pub(crate) fn count(&mut self, max: usize) -> Result<usize, Error> {
        check_cancel(self.cancel)?;
        let n = self.u()? as usize;
        limit(n, max, "vector length")?;
        require(n <= self.bytes.len(), "truncated vector")?;
        Ok(n)
    }

    pub(crate) fn word_count(&mut self) -> Result<usize, Error> {
        let n = self.u()? as usize;
        require(n <= self.bytes.len() / 4, "truncated words")?;
        Ok(n)
    }

    pub(crate) fn list<T>(
        &mut self,
        max: usize,
        mut read: impl FnMut(&mut Self) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        let n = self.count(max)?;
        read_list(n, self.cancel, || read(self))
    }
}

/// A framed count bounds references, but does not prove that the records
/// exist. Decode the first item before reserving even the initial batch.
pub(super) fn read_list<T>(
    count: usize,
    cancel: &CancellationToken,
    mut read: impl FnMut() -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let mut items = Vec::new();
    for i in 0..count {
        if i % 256 == 0 {
            check_cancel(cancel)?;
        }
        let item = read()?;
        if items.len() == items.capacity() {
            reserve(&mut items, if i == 0 { count.min(4096) } else { 1 })?;
        }
        items.push(item);
    }
    Ok(items)
}

pub(crate) struct Output<'c> {
    pub(crate) bytes: Vec<u8>,
    pub(crate) cancel: &'c CancellationToken,
}

impl<'c> Output<'c> {
    pub(crate) fn new(cancel: &'c CancellationToken) -> Self {
        Self {
            bytes: Vec::new(),
            cancel,
        }
    }

    pub(crate) fn bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        reserve(&mut self.bytes, bytes.len())?;
        for chunk in bytes.chunks(65536) {
            if chunk.len() >= 4096 {
                check_cancel(self.cancel)?;
            }
            self.bytes.extend_from_slice(chunk);
        }
        Ok(())
    }

    pub(crate) fn b(&mut self, b: u8) -> Result<(), Error> {
        reserve(&mut self.bytes, 1)?;
        self.bytes.push(b);
        Ok(())
    }

    pub(crate) fn flag(&mut self, value: bool) -> Result<(), Error> {
        self.b(u8::from(value))
    }

    pub(crate) fn w(&mut self, w: u32) -> Result<(), Error> {
        self.bytes(&w.to_le_bytes())
    }

    pub(crate) fn q(&mut self, q: u64) -> Result<(), Error> {
        self.bytes(&q.to_le_bytes())
    }

    pub(crate) fn u(&mut self, mut n: u32) -> Result<(), Error> {
        while n >= 128 {
            self.b((n as u8) | 0x80)?;
            n >>= 7;
        }
        self.b(n as u8)
    }

    pub(crate) fn index(&mut self, n: usize) -> Result<(), Error> {
        self.u(u32::try_from(n).map_err(|_| Error::Limit("32-bit index"))?)
    }

    pub(crate) fn blob(&mut self, data: &[u8]) -> Result<(), Error> {
        self.index(data.len())?;
        self.bytes(data)
    }

    pub(super) fn strings(&mut self, values: &[Arc<str>]) -> Result<(), Error> {
        self.count(values.len())?;
        for value in values {
            check_cancel(self.cancel)?;
            self.blob(value.as_bytes())?;
        }
        Ok(())
    }

    pub(crate) fn count(&mut self, n: usize) -> Result<(), Error> {
        check_cancel(self.cancel)?;
        self.index(n)
    }
}

/// Reserve against the actual destination's address space before extending it.
pub(crate) fn reserve<T>(items: &mut Vec<T>, additional: usize) -> Result<(), Error> {
    items
        .try_reserve(additional)
        .map_err(|_| Error::Limit("allocation"))
}
