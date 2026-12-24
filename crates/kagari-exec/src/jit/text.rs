//! Immutable UTF-8 queries available to installed scalar operations.
use std::{slice, str};

/// Resolved by the executing definition. Offline projections keep module rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiteralSource {
    /// Address of a process-lifetime immutable String. In-memory JIT only.
    Static(usize),
    /// Local row in this body's one defining table.
    Table(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextQuery {
    Empty,
    Byte,
    Boundary,
    Char,
    Count,
    StartsWith,
    EndsWith,
}

/// Total operations on a verified Unicode scalar. ASCII sets are fixed
/// at registration and copied into generated code as two immediate words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharQuery {
    Code,
    Utf8,
    Utf16,
    Ascii(&'static [u64; 2]),
}

pub fn decode(source: &str, offset: u64) -> Option<char> {
    source.get(usize::try_from(offset).ok()?..)?.chars().next()
}

// SAFETY: the caller lends the complete initialized tail of a live
// immutable String. No reference escapes the synchronous leaf.
unsafe fn with_utf8(source: *const u8, len: usize, query: impl FnOnce(&str) -> u64) -> u64 {
    query(unsafe { str::from_utf8_unchecked(slice::from_raw_parts(source, len)) })
}

pub(super) unsafe extern "C" fn decode_char(source: *const u8, len: usize, offset: u64) -> u64 {
    unsafe {
        with_utf8(source, len, |text| {
            decode(text, offset).map_or(u64::MAX, |ch| ch as u64)
        })
    }
}

pub(super) unsafe extern "C" fn count_chars(source: *const u8, len: usize) -> u64 {
    unsafe { with_utf8(source, len, |text| text.chars().count() as u64) }
}
