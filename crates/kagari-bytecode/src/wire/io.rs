//! F1 primitive fields. Each expanded executable shares one vector and word
//! budget. Bounded optional sections start with their own independent budgets.

use super::{Error, MAX_FILE_BYTES, check_cancel, limit, require};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::decode_limits::{MAX_INSTRUCTIONS, MAX_TABLE_RECORDS};
use std::{cell::Cell, str};

/// Byte count of a minimally encoded vector length (F1).
pub(crate) fn length_bytes(n: usize) -> usize {
    (usize::BITS - n.leading_zeros()).max(1).div_ceil(7) as usize
}

#[derive(Default)]
pub(crate) struct Budget {
    elements: Cell<usize>,
    words: Cell<usize>,
    owned: Cell<usize>,
}

impl Budget {
    fn charge(used: &Cell<usize>, n: usize, max: usize, what: &'static str) -> Result<(), Error> {
        let total = used.get().saturating_add(n);
        limit(total, max, what)?;
        used.set(total);
        Ok(())
    }

    pub(crate) fn owned(&self, bytes: usize) -> Result<(), Error> {
        // A short table reference can otherwise clone large strings, signatures
        // and layouts into every referring record.
        Self::charge(
            &self.owned,
            bytes,
            MAX_FILE_BYTES * 4,
            "expanded record storage",
        )
    }

    fn elements(&self, n: usize) -> Result<(), Error> {
        Self::charge(&self.elements, n, MAX_TABLE_RECORDS, "vector elements")
    }

    fn words(&self, n: usize) -> Result<(), Error> {
        Self::charge(&self.words, n, MAX_INSTRUCTIONS, "instruction words")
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

    pub(crate) fn count(&mut self, max: usize) -> Result<usize, Error> {
        check_cancel(self.cancel)?;
        let n = self.u()? as usize;
        limit(n, max, "vector length")?;
        require(n <= self.bytes.len(), "truncated vector")?;
        self.budget.elements(n)?;
        Ok(n)
    }

    pub(crate) fn word_count(&mut self) -> Result<usize, Error> {
        let n = self.u()? as usize;
        self.budget.words(n)?;
        require(n <= self.bytes.len() / 4, "truncated words")?;
        Ok(n)
    }

    pub(crate) fn list<T>(
        &mut self,
        max: usize,
        mut read: impl FnMut(&mut Self) -> Result<T, Error>,
    ) -> Result<Vec<T>, Error> {
        let n = self.count(max)?;
        self.budget.owned(n.saturating_mul(size_of::<T>()))?;
        let mut items = Vec::with_capacity(n.min(4096));
        for i in 0..n {
            if i % 256 == 0 {
                check_cancel(self.cancel)?;
            }
            items.push(read(self)?);
        }
        Ok(items)
    }
}

pub(crate) struct Output<'c> {
    pub(crate) bytes: Vec<u8>,
    pub(crate) cancel: &'c CancellationToken,
    budget: &'c Budget,
}

impl<'c> Output<'c> {
    pub(crate) fn new(cancel: &'c CancellationToken, budget: &'c Budget) -> Self {
        Self {
            bytes: Vec::new(),
            cancel,
            budget,
        }
    }

    pub(crate) fn bytes(&mut self, bytes: &[u8]) -> Result<(), Error> {
        limit(
            self.bytes.len().saturating_add(bytes.len()),
            MAX_FILE_BYTES,
            "encoded bytes",
        )?;
        for chunk in bytes.chunks(65536) {
            if chunk.len() >= 4096 {
                check_cancel(self.cancel)?;
            }
            self.bytes.extend_from_slice(chunk);
        }
        Ok(())
    }

    pub(crate) fn b(&mut self, b: u8) -> Result<(), Error> {
        if self.bytes.len() >= MAX_FILE_BYTES {
            return Err(Error::Limit("encoded bytes"));
        }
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

    pub(crate) fn count(&mut self, n: usize) -> Result<(), Error> {
        check_cancel(self.cancel)?;
        self.budget.elements(n)?;
        self.index(n)
    }

    pub(crate) fn word_count(&mut self, n: usize) -> Result<(), Error> {
        self.budget.words(n)?;
        self.index(n)
    }
}
