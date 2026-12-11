//! Cooperative UTF-8 operations over immutable, non-escaping argument loans.

use std::{cell::Cell, cmp::Ordering};

use crate::{heap::GcError, vm::Fault};

pub(super) const WORK_BYTES: usize = 4096;

pub(super) type Poll<'a> = &'a mut dyn FnMut() -> Result<(), Fault>;

pub(super) fn get_slice(source: &str, start: u64, end: u64) -> Option<&str> {
    source.get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
}

pub(super) fn slice(source: &str, start: u64, end: u64) -> Result<&str, Fault> {
    get_slice(source, start, end).ok_or(Fault::StringSliceOutOfBounds { start, end })
}

pub(super) fn char_count(source: &str, poll: Poll<'_>) -> Result<u64, Fault> {
    let mut count = 0;
    for chunk in source.as_bytes().chunks(WORK_BYTES) {
        poll()?;
        // A valid string has exactly one non-continuation byte per scalar.
        count += chunk.iter().filter(|&&byte| byte & 0xc0 != 0x80).count() as u64;
    }
    Ok(count)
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
    let prefixes = legacy_prefixes(pattern, poll)?;
    find_prepared::<false>(source, pattern, &prefixes, poll)
}

pub(super) fn prefix_slots(pattern_len: usize) -> usize {
    if pattern_len > WORK_BYTES {
        pattern_len
    } else {
        0
    }
}

// The legacy typed providers have no scratch scope. Keep their fallible Rust
// allocation, but use the same kernel as the actor-accounted String APIs.
fn legacy_prefixes(pattern: &str, poll: Poll<'_>) -> Result<Vec<Cell<usize>>, Fault> {
    let slots = prefix_slots(pattern.len());
    let mut prefixes = Vec::new();
    if slots != 0 {
        poll()?;
        prefixes
            .try_reserve_exact(slots)
            .map_err(|_| GcError::AllocationFailure)?;
        while prefixes.len() < slots {
            poll()?;
            prefixes.resize_with((prefixes.len() + WORK_BYTES).min(slots), Cell::default);
        }
        prepare_prefixes::<false>(pattern, &prefixes, poll)?;
    }
    Ok(prefixes)
}

/// Search using a table already prepared for this exact pattern and direction.
pub(super) fn find_prepared<const REVERSE: bool>(
    source: &str,
    pattern: &str,
    prefixes: &[Cell<usize>],
    poll: Poll<'_>,
) -> Result<Option<usize>, Fault> {
    if pattern.len() > source.len() {
        return Ok(None);
    }
    if pattern.is_empty() {
        return Ok(Some(if REVERSE { source.len() } else { 0 }));
    }
    debug_assert_eq!(prefixes.len(), prefix_slots(pattern.len()));
    if prefixes.is_empty() {
        if REVERSE {
            rfind_short(source, pattern, poll)
        } else {
            find_short(source, pattern, poll)
        }
    } else if REVERSE {
        let offset = find_long::<true>(pattern, prefixes, source.bytes().rev(), poll)?;
        Ok(offset.map(|last| source.len() - 1 - last))
    } else {
        let offset = find_long::<false>(pattern, prefixes, source.bytes(), poll)?;
        Ok(offset.map(|last| last + 1 - pattern.len()))
    }
}

fn rfind_short(source: &str, pattern: &str, poll: Poll<'_>) -> Result<Option<usize>, Fault> {
    let mut end = source.len();
    while end >= pattern.len() {
        poll()?;
        let previous = source.ceil_char_boundary(end.saturating_sub(WORK_BYTES));
        let start = source.floor_char_boundary(previous.saturating_sub(pattern.len() - 1));
        if let Some(index) = source[start..end].rfind(pattern) {
            return Ok(Some(start + index));
        }
        end = previous;
    }
    Ok(None)
}

fn find_short(source: &str, pattern: &str, poll: Poll<'_>) -> Result<Option<usize>, Fault> {
    let mut cursor = 0;
    while source.len() - cursor >= pattern.len() {
        poll()?;
        // Keep enough lookahead for a match spanning the UTF-8-aligned edge.
        let next = source.floor_char_boundary(cursor.saturating_add(WORK_BYTES));
        let end = source.ceil_char_boundary(next.saturating_add(pattern.len() - 1));
        if let Some(index) = source[cursor..end].find(pattern) {
            return Ok(Some(cursor + index));
        }
        cursor = next;
    }
    Ok(None)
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
    let prefixes = legacy_prefixes(from, poll)?;
    let mut matches = Replacements::new();
    while let Some(position) = matches.next(source, from, &prefixes, poll)? {
        append(&mut output, &source[cursor..position], poll)?;
        append(&mut output, to, poll)?;
        cursor = position + from.len();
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

pub(super) struct Replacements {
    next: Option<usize>,
}

impl Replacements {
    pub(super) fn new() -> Self {
        Self { next: Some(0) }
    }

    /// Continue against the same immutable source, pattern and forward table.
    /// Retain only a byte coordinate, not a heap or scratch loan.
    pub(super) fn next(
        &mut self,
        source: &str,
        pattern: &str,
        prefixes: &[Cell<usize>],
        poll: Poll<'_>,
    ) -> Result<Option<usize>, Fault> {
        let Some(start) = self.next else {
            return Ok(None);
        };
        let found = find_prepared::<false>(&source[start..], pattern, prefixes, poll)?
            .map(|index| start + index);
        self.next = found.and_then(|index| {
            if pattern.is_empty() {
                // The terminal boundary matches too, but must not repeat.
                source[index..]
                    .chars()
                    .next()
                    .map(|ch| index + ch.len_utf8())
            } else {
                Some(index + pattern.len())
            }
        });
        Ok(found)
    }
}

pub(super) fn prepare_prefixes<const REVERSE: bool>(
    pattern: &str,
    prefixes: &[Cell<usize>],
    poll: Poll<'_>,
) -> Result<(), Fault> {
    assert_eq!(prefixes.len(), prefix_slots(pattern.len()));
    if let Some((first, rest)) = prefixes.split_first() {
        first.set(0);
        let mut budget = WorkBudget::new(poll);
        let mut matched = 0;
        for (index, slot) in rest.iter().enumerate() {
            let byte = pattern_byte::<REVERSE>(pattern, index + 1);
            matched = advance::<REVERSE>(pattern, prefixes, matched, byte, &mut budget)?;
            slot.set(matched);
        }
    }
    Ok(())
}

fn find_long<const REVERSE: bool>(
    pattern: &str,
    prefixes: &[Cell<usize>],
    bytes: impl Iterator<Item = u8>,
    poll: Poll<'_>,
) -> Result<Option<usize>, Fault> {
    let mut budget = WorkBudget::new(poll);
    let mut matched = 0;
    for (offset, byte) in bytes.enumerate() {
        matched = advance::<REVERSE>(pattern, prefixes, matched, byte, &mut budget)?;
        if matched == pattern.len() {
            // A valid UTF-8 literal can only match at scalar boundaries.
            return Ok(Some(offset));
        }
    }
    Ok(None)
}

// KMP keeps repeated-prefix search and replacement linear when the pattern
// no longer fits a bounded libstd search window, in either direction.
fn advance<const REVERSE: bool>(
    pattern: &str,
    prefixes: &[Cell<usize>],
    mut matched: usize,
    byte: u8,
    budget: &mut WorkBudget<'_>,
) -> Result<usize, Fault> {
    budget.step()?;
    while matched != 0 && byte != pattern_byte::<REVERSE>(pattern, matched) {
        budget.step()?;
        matched = prefixes[matched - 1].get();
    }
    Ok(matched + usize::from(byte == pattern_byte::<REVERSE>(pattern, matched)))
}

fn pattern_byte<const REVERSE: bool>(pattern: &str, index: usize) -> u8 {
    let index = if REVERSE {
        pattern.len() - 1 - index
    } else {
        index
    };
    pattern.as_bytes()[index]
}

pub(super) struct WorkBudget<'a> {
    poll: Poll<'a>,
    left: usize,
}

impl<'a> WorkBudget<'a> {
    pub(super) fn new(poll: Poll<'a>) -> Self {
        Self { poll, left: 0 }
    }

    pub(super) fn step(&mut self) -> Result<(), Fault> {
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

    use crate::native::bundled::string::poller;

    #[cfg(feature = "cancellation")]
    use super::Poll;
    use super::{
        Fault, WORK_BYTES, affix, char_count, compare, copy, find, find_prepared, get_slice,
        prefix_slots, prepare_prefixes, replace, slice, trim,
    };
    use std::{cell::Cell, cmp::Ordering};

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
    fn reverse_search_overlaps_matches_and_spans_a_utf8_window_edge() {
        let pattern = "é🙂é";
        let tail = "x".repeat(WORK_BYTES - 3);
        let source = format!("{pattern}aé🙂é🙂é{tail}");
        let mut poll = || Ok(());
        assert_eq!(
            find_prepared::<true>(&source, pattern, &[], &mut poll).unwrap(),
            source.rfind(pattern)
        );
        assert_eq!(
            find_prepared::<true>(&source, "", &[], &mut poll).unwrap(),
            Some(source.len())
        );
        assert_eq!(
            find_prepared::<true>(&source, "missing", &[], &mut poll).unwrap(),
            None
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
        let prefixes = vec![Cell::new(0); prefix_slots(pattern.len())];
        prepare_prefixes::<true>(&pattern, &prefixes, &mut poll).unwrap();
        assert_eq!(
            find_prepared::<true>(&source, &pattern, &prefixes, &mut poll).unwrap(),
            source.rfind(&pattern)
        );
        assert_eq!(
            replace(&source, &pattern, "🙂", &mut poll).unwrap(),
            source.replace(&pattern, "🙂")
        );
    }

    #[test]
    #[cfg(feature = "cancellation")]
    fn long_work_observes_cancellation_after_starting() {
        let long = "é".repeat(WORK_BYTES * 2);
        let padded = "　".repeat(WORK_BYTES) + "ok";
        assert_interrupted(2, |poll| find(&long, "missing", poll));
        assert_interrupted(2, |poll| find_prepared::<true>(&long, "missing", &[], poll));
        assert_interrupted(2, |poll| char_count(&long, poll));
        let pattern = "ab".repeat(WORK_BYTES);
        let prefixes = vec![Cell::new(0); prefix_slots(pattern.len())];
        assert_interrupted(2, |poll| {
            prepare_prefixes::<true>(&pattern, &prefixes, poll)
        });
        prepare_prefixes::<true>(&pattern, &prefixes, &mut || Ok(())).unwrap();
        assert_interrupted(2, |poll| {
            find_prepared::<true>(&long, &pattern, &prefixes, poll)
        });
        assert_interrupted(2, |poll| affix(&long, &long, true, poll));
        assert_interrupted(2, |poll| trim(&padded, true, false, poll));
        assert_interrupted(2, |poll| copy(&long, poll));
        assert_interrupted(2, |poll| compare(&long, &long, poll));
        // Deletion may scan many matches without ever appending any output.
        assert_interrupted(2, |poll| replace(&long, "é", "", poll));
    }

    #[cfg(feature = "cancellation")]
    fn assert_interrupted<T>(at: usize, work: impl FnOnce(Poll<'_>) -> Result<T, Fault>) {
        let token = CancellationToken::default();
        let mut polls = 0;
        let result = work(&mut || {
            polls += 1;
            if polls == at {
                token.cancel();
            }
            poller(&token)()
        });
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert_eq!(polls, at);
    }

    #[test]
    #[cfg(not(feature = "cancellation"))]
    fn long_work_finishes_with_an_already_cancelled_execution_token() {
        let token = CancellationToken::default();
        token.cancel();
        let poll = &mut poller(&token);
        let long = "é".repeat(WORK_BYTES * 2);
        assert_eq!(char_count(&long, poll).unwrap(), (WORK_BYTES * 2) as u64);
        assert_eq!(compare(&long, &long, poll).unwrap(), Ordering::Equal);
        assert_eq!(copy(&long, poll).unwrap(), long);
        assert_eq!(find(&long, "missing", poll).unwrap(), None);
        assert!(affix(&long, &long, true, poll).unwrap());
        assert_eq!(replace(&long, "é", "", poll).unwrap(), "");
        let padded = "　".repeat(WORK_BYTES) + "ok";
        assert_eq!(trim(&padded, true, false, poll).unwrap(), "ok");
        let prefixes = vec![Cell::new(0); prefix_slots(long.len())];
        prepare_prefixes::<true>(&long, &prefixes, poll).unwrap();
        assert_eq!(
            find_prepared::<true>(&long, &long, &prefixes, poll).unwrap(),
            Some(0)
        );
        assert!(token.check().is_err());
    }

    #[test]
    fn slice_reports_original_offsets_without_clamping_or_utf8_rounding() {
        let source = "aé🙂z";
        assert_eq!(slice(source, 1, 7).unwrap(), "é🙂");
        assert_eq!(get_slice(source, 1, 7), Some("é🙂"));
        assert_eq!(char_count("é e\u{301}🙂", &mut || Ok(())).unwrap(), 5);
        assert_eq!(slice(source, 8, 8).unwrap(), "");
        for (start, end) in [(2, 3), (7, 3), (0, u64::MAX)] {
            assert_eq!(get_slice(source, start, end), None);
            let error = slice(source, start, end).unwrap_err();
            assert!(matches!(
                error,
                Fault::StringSliceOutOfBounds { start: actual_start, end: actual_end }
                    if (actual_start, actual_end) == (start, end)
            ));
        }
    }
}
