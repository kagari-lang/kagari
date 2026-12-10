//! Cooperative UTF-8 operations over immutable, non-escaping argument loans.

use crate::{heap::GcError, vm::Fault};
use std::cmp::Ordering;

const WORK_BYTES: usize = 4096;

type Poll<'a> = &'a mut dyn FnMut() -> Result<(), Fault>;

pub(super) fn slice(source: &str, start: u64, end: u64) -> Result<&str, Fault> {
    usize::try_from(start)
        .ok()
        .zip(usize::try_from(end).ok())
        .and_then(|(start, end)| source.get(start..end))
        .ok_or(Fault::StringSliceOutOfBounds { start, end })
}

pub(super) fn copy(source: &str, poll: Poll<'_>) -> Result<String, Fault> {
    let mut output = String::new();
    append(&mut output, source, poll)?;
    Ok(output)
}

pub(super) fn compare(left: &str, right: &str, poll: Poll<'_>) -> Result<Ordering, Fault> {
    for (prefix, other) in left
        .as_bytes()
        .chunks(WORK_BYTES)
        .zip(right.as_bytes().chunks(WORK_BYTES))
    {
        poll()?;
        let order = prefix.cmp(other);
        if order != Ordering::Equal {
            return Ok(order);
        }
    }
    Ok(left.len().cmp(&right.len()))
}

pub(super) fn affix(
    source: &str,
    pattern: &str,
    suffix: bool,
    poll: Poll<'_>,
) -> Result<bool, Fault> {
    let Some(unmatched_len) = source.len().checked_sub(pattern.len()) else {
        return Ok(false);
    };
    let start = if suffix { unmatched_len } else { 0 };
    let region = &source.as_bytes()[start..start + pattern.len()];
    for (left, right) in region
        .chunks(WORK_BYTES)
        .zip(pattern.as_bytes().chunks(WORK_BYTES))
    {
        poll()?;
        if left != right {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn find(source: &str, pattern: &str, poll: Poll<'_>) -> Result<Option<usize>, Fault> {
    if pattern.len() > source.len() {
        return Ok(None);
    }
    Matcher::new(pattern, poll)?.find_from(source, 0, poll)
}

pub(super) fn trim<'a>(
    mut source: &'a str,
    start: bool,
    end: bool,
    poll: Poll<'_>,
) -> Result<&'a str, Fault> {
    while start && !source.is_empty() {
        poll()?;
        let split = source.floor_char_boundary(WORK_BYTES.min(source.len()));
        let chunk = &source[..split];
        let tail = chunk.trim_start();
        source = &source[split - tail.len()..];
        if !tail.is_empty() {
            break;
        }
    }
    while end && !source.is_empty() {
        poll()?;
        let split = source.ceil_char_boundary(source.len().saturating_sub(WORK_BYTES));
        let chunk = &source[split..];
        let head = chunk.trim_end();
        source = &source[..split + head.len()];
        if !head.is_empty() {
            break;
        }
    }
    Ok(source)
}

pub(super) fn replace(source: &str, from: &str, to: &str, poll: Poll<'_>) -> Result<String, Fault> {
    if from.is_empty() && to.is_empty() || from.len() > source.len() {
        return copy(source, poll);
    }
    let mut output = String::new();
    let mut cursor = 0;
    if from.is_empty() {
        // Rust's empty substring matches once at each scalar boundary,
        // including the final boundary and the single boundary of empty text.
        for (position, _) in source.match_indices("") {
            append(&mut output, &source[cursor..position], poll)?;
            append(&mut output, to, poll)?;
            cursor = position;
        }
    } else {
        let matcher = Matcher::new(from, poll)?;
        while let Some(position) = matcher.find_from(source, cursor, poll)? {
            append(&mut output, &source[cursor..position], poll)?;
            append(&mut output, to, poll)?;
            cursor = position + from.len();
        }
    }
    append(&mut output, &source[cursor..], poll)?;
    Ok(output)
}

fn append(output: &mut String, source: &str, poll: Poll<'_>) -> Result<(), Fault> {
    if source.is_empty() {
        return Ok(());
    }
    poll()?;
    output
        .len()
        .checked_add(source.len())
        .and_then(|len| u32::try_from(len).ok())
        .ok_or(Fault::StringTooLong)?;
    output
        .try_reserve(source.len())
        .map_err(|_| GcError::AllocationFailure)?;
    let mut cursor = 0;
    while cursor < source.len() {
        let end = source.floor_char_boundary(cursor.saturating_add(WORK_BYTES));
        output.push_str(&source[cursor..end]);
        cursor = end;
        if cursor != source.len() {
            poll()?;
        }
    }
    Ok(())
}

struct Matcher<'a> {
    pattern: &'a str,
    prefixes: Vec<usize>,
}

impl<'a> Matcher<'a> {
    fn new(pattern: &'a str, poll: Poll<'_>) -> Result<Self, Fault> {
        let mut prefixes = Vec::new();
        if pattern.len() > WORK_BYTES {
            poll()?;
            prefixes
                .try_reserve_exact(pattern.len())
                .map_err(|_| GcError::AllocationFailure)?;
            prefixes.push(0);
            let mut budget = WorkBudget::new(poll);
            let mut matched = 0;
            for &byte in &pattern.as_bytes()[1..] {
                matched = advance(pattern.as_bytes(), &prefixes, matched, byte, &mut budget)?;
                prefixes.push(matched);
            }
        }
        Ok(Self { pattern, prefixes })
    }

    fn find_from(
        &self,
        source: &str,
        cursor: usize,
        poll: Poll<'_>,
    ) -> Result<Option<usize>, Fault> {
        if self.pattern.is_empty() {
            return Ok(Some(cursor));
        }
        if self.pattern.len() > source.len() - cursor {
            return Ok(None);
        }
        if self.prefixes.is_empty() {
            return self.find_short(source, cursor, poll);
        }
        let mut budget = WorkBudget::new(poll);
        let mut matched = 0;
        for (offset, &byte) in source.as_bytes()[cursor..].iter().enumerate() {
            matched = advance(
                self.pattern.as_bytes(),
                &self.prefixes,
                matched,
                byte,
                &mut budget,
            )?;
            if matched == self.pattern.len() {
                // A UTF-8 substring matches only at scalar boundaries, even
                // though matching itself compares bytes.
                return Ok(Some(cursor + offset + 1 - matched));
            }
        }
        Ok(None)
    }

    fn find_short(
        &self,
        source: &str,
        mut cursor: usize,
        poll: Poll<'_>,
    ) -> Result<Option<usize>, Fault> {
        while source.len() - cursor >= self.pattern.len() {
            poll()?;
            // Only the match's start needs to precede `next`. Keep enough
            // lookahead for a match spanning that UTF-8-aligned window edge.
            let next = source.floor_char_boundary(cursor.saturating_add(WORK_BYTES));
            let end = source.ceil_char_boundary(next.saturating_add(self.pattern.len() - 1));
            if let Some(index) = source[cursor..end].find(self.pattern) {
                return Ok(Some(cursor + index));
            }
            cursor = next;
        }
        Ok(None)
    }
}

// Use KMP only when a single pattern no longer fits in the bounded lookahead
// window. Reusing its table for replacement keeps highly repetitive input
// linear without an uninterruptible preprocessing or search step in libstd.
fn advance(
    pattern: &[u8],
    prefixes: &[usize],
    mut matched: usize,
    byte: u8,
    budget: &mut WorkBudget<'_>,
) -> Result<usize, Fault> {
    budget.step()?;
    while matched != 0 && byte != pattern[matched] {
        budget.step()?;
        matched = prefixes[matched - 1];
    }
    Ok(matched + usize::from(byte == pattern[matched]))
}

struct WorkBudget<'a> {
    poll: Poll<'a>,
    left: usize,
}

impl<'a> WorkBudget<'a> {
    fn new(poll: Poll<'a>) -> Self {
        Self { poll, left: 0 }
    }

    fn step(&mut self) -> Result<(), Fault> {
        if self.left == 0 {
            (self.poll)()?;
            self.left = WORK_BYTES;
        }
        self.left -= 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::cancellation::CancellationToken;

    use super::{Fault, Poll, WORK_BYTES, affix, compare, copy, find, replace, slice, trim};
    use std::cmp::Ordering;

    #[test]
    fn comparison_keeps_byte_order_across_chunk_boundaries() {
        let prefix = "x".repeat(WORK_BYTES - 1) + "\0";
        let shorter_scalar = prefix.clone() + "é";
        let longer_scalar = prefix.clone() + "🙂";
        let mut poll = || Ok(());
        assert_eq!(
            compare(&prefix, &shorter_scalar, &mut poll).unwrap(),
            Ordering::Less
        );
        assert_eq!(
            compare(&shorter_scalar, &shorter_scalar, &mut poll).unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            compare(&longer_scalar, &shorter_scalar, &mut poll).unwrap(),
            Ordering::Greater
        );
    }

    #[test]
    fn short_pattern_can_span_a_utf8_window_edge() {
        let source = "x".repeat(WORK_BYTES - 4) + "aé🙂\0aé🙂";
        let mut poll = || Ok(());
        assert_eq!(
            find(&source, "aé🙂", &mut poll).unwrap(),
            Some(WORK_BYTES - 4)
        );
        assert_eq!(
            find(&source, "\0", &mut poll).unwrap(),
            Some(WORK_BYTES + 3)
        );
        assert_eq!(
            find(&source, "é🙂\0a", &mut poll).unwrap(),
            source.find("é🙂\0a")
        );
    }

    #[test]
    fn long_literal_search_and_replacement_reuse_a_matcher_for_repeated_prefixes() {
        let pattern = "ab".repeat(WORK_BYTES / 2) + "é";
        let source = "ab".repeat(WORK_BYTES) + &pattern + &pattern + "!";
        let mut poll = || Ok(());
        assert_eq!(
            find(&source, &pattern, &mut poll).unwrap(),
            Some(2 * WORK_BYTES)
        );
        assert_eq!(
            replace(&source, &pattern, "🙂", &mut poll).unwrap(),
            source.replace(&pattern, "🙂")
        );
    }

    #[test]
    fn long_work_observes_cancellation_after_starting() {
        let long = "é".repeat(WORK_BYTES * 2);
        let padded = "　".repeat(WORK_BYTES) + "ok";
        assert_interrupted(2, |poll| find(&long, "missing", poll));
        assert_interrupted(3, |poll| find(&long, &long[..WORK_BYTES * 2], poll));
        assert_interrupted(2, |poll| affix(&long, &long, true, poll));
        assert_interrupted(2, |poll| trim(&padded, true, false, poll));
        assert_interrupted(2, |poll| copy(&long, poll));
        assert_interrupted(2, |poll| compare(&long, &long, poll));
        // Deletion may scan many matches without ever appending any output.
        assert_interrupted(2, |poll| replace(&long, "é", "", poll));
    }

    fn assert_interrupted<T>(at: usize, work: impl FnOnce(Poll<'_>) -> Result<T, Fault>) {
        let token = CancellationToken::default();
        let mut polls = 0;
        let result = work(&mut || {
            polls += 1;
            if polls == at {
                token.cancel();
            }
            token.check().map_err(|_| Fault::Cancelled)
        });
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert_eq!(polls, at);
    }

    #[test]
    fn slice_reports_original_offsets_without_clamping_or_utf8_rounding() {
        let source = "aé🙂z";
        assert_eq!(slice(source, 1, 7).unwrap(), "é🙂");
        assert_eq!(slice(source, 8, 8).unwrap(), "");
        for (start, end) in [(2, 3), (7, 3), (0, u64::MAX)] {
            let error = slice(source, start, end).unwrap_err();
            assert!(matches!(
                error,
                Fault::StringSliceOutOfBounds { start: actual_start, end: actual_end }
                    if (actual_start, actual_end) == (start, end)
            ));
        }
    }
}
