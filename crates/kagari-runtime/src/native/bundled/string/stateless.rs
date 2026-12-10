//! Stateless String adapters that build output in the existing accounted scratch scope.

mod case;
pub(super) mod search;
mod utf8;

#[cfg(test)]
mod quota;

use std::{ops::Range, str};

use kagari_types::scalar::BuiltinType;

use crate::{
    heap::GcError,
    native::{
        binding::NativeFault,
        bundled::CompactBinding,
        generic::{GenericNativeFn, GenericParam, GenericResult},
    },
    vm::{
        Fault,
        native::generic::{GenericCtx, GenericOutput, GenericValue},
    },
};

use super::{
    poller,
    text::{self, Replacements, WORK_BYTES},
};

const STRING: GenericParam = GenericParam::Builtin(BuiltinType::String);
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);

impl CompactBinding {
    pub(crate) fn string_find() -> Self {
        Self::generic::<Find<false>>()
    }

    pub(crate) fn string_rfind() -> Self {
        Self::generic::<Find<true>>()
    }

    pub(crate) fn string_get_slice() -> Self {
        Self::generic::<GetSlice>()
    }

    pub(crate) fn string_repeat() -> Self {
        Self::generic::<Repeat>()
    }

    pub(crate) fn string_replacen() -> Self {
        Self::generic::<ReplaceN>()
    }
}

struct Find<const REVERSE: bool>;

impl<const REVERSE: bool> GenericNativeFn for Find<REVERSE> {
    const PARAMETERS: &'static [GenericParam] = &[STRING, STRING];
    const RESULT: GenericResult = GenericResult::Option(U64);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let source = cx.arg(0)?;
        let pattern = cx.arg(1)?;
        let found = search::find::<REVERSE>(cx, &source, &pattern, 0)?;
        Ok(GenericOutput::Option(
            found.map(|index| cx.scalar(index as u64)).transpose()?,
        ))
    }
}

struct GetSlice;

impl GenericNativeFn for GetSlice {
    const PARAMETERS: &'static [GenericParam] = &[STRING, U64, U64];
    const RESULT: GenericResult = GenericResult::Option(STRING);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let source = cx.arg(0)?;
        let start = scalar_arg(cx, 1)?;
        let end = scalar_arg(cx, 2)?;
        let valid = cx.with_string(&source, |text| text::get_slice(text, start, end).is_some())?;
        if !valid {
            return Ok(GenericOutput::Option(None));
        }
        let result = cx.string_range(&source, start as usize..end as usize)?;
        Ok(GenericOutput::Option(Some(result)))
    }
}

struct Repeat;

impl GenericNativeFn for Repeat {
    const PARAMETERS: &'static [GenericParam] = &[STRING, U64];
    const RESULT: GenericResult = GenericResult::Value(STRING);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let source = cx.arg(0)?;
        let count = scalar_arg(cx, 1)?;
        let len = cx.with_string(&source, str::len)?;
        checked_repeat_len(len, count)?;
        if count == 1 || len == 0 {
            return Ok(GenericOutput::Value(source));
        }
        let result = build(cx, |cx| append_repeated(cx, &source, len, count))?;
        Ok(GenericOutput::Value(result))
    }
}

fn checked_repeat_len(len: usize, count: u64) -> Result<(), Fault> {
    (len as u64)
        .checked_mul(count)
        .filter(|&total| total <= u64::from(u32::MAX) && total <= isize::MAX as u64)
        .ok_or(Fault::StringTooLong)?;
    Ok(())
}

fn append_repeated(
    cx: &mut GenericCtx<'_, '_>,
    source: &GenericValue<'_>,
    len: usize,
    mut count: u64,
) -> Result<(), NativeFault> {
    if count == 0 {
        return Ok(());
    }
    if len > WORK_BYTES {
        for _ in 0..count {
            cx.append_string(source)?;
        }
        return Ok(());
    }
    let per_batch = ((WORK_BYTES / len) as u64).min(count);
    let mut buffer = [0; WORK_BYTES];
    let batch_len = len * per_batch as usize;
    cx.with_string(source, |text| {
        buffer[..len].copy_from_slice(text.as_bytes())
    })?;
    let mut filled = len;
    while filled < batch_len {
        let n = filled.min(batch_len - filled);
        buffer.copy_within(..n, filled);
        filled += n;
    }
    let batch = str::from_utf8(&buffer[..batch_len]).expect("whole repetitions of valid UTF-8");
    while count >= per_batch {
        cx.append_text(batch)?;
        count -= per_batch;
    }
    if count != 0 {
        cx.append_text(&batch[..len * count as usize])?;
    }
    Ok(())
}

struct ReplaceN;

impl GenericNativeFn for ReplaceN {
    const PARAMETERS: &'static [GenericParam] = &[STRING, STRING, STRING, U64];
    const RESULT: GenericResult = GenericResult::Value(STRING);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let source = cx.arg(0)?;
        let pattern = cx.arg(1)?;
        let replacement = cx.arg(2)?;
        let count = scalar_arg(cx, 3)?;
        let len = cx.with_string(&source, str::len)?;
        let pattern_len = cx.with_string(&pattern, str::len)?;
        if count == 0
            || pattern_len > len
            || (pattern_len == 0 && cx.with_string(&replacement, str::is_empty)?)
        {
            return Ok(GenericOutput::Value(source));
        }

        let result = build(cx, |cx| {
            // Charge the table and the growing output together, but release
            // the table before materializing the final String.
            search::with_prepared::<false, _>(cx, &pattern, pattern_len, |cx, search| {
                let mut matches = Replacements::new();
                let mut cursor = 0;
                let mut buffer = [0; WORK_BYTES];
                for _ in 0..count {
                    let prefixes = search.prefixes(cx)?;
                    let found = cx.with_string(&source, |text| {
                        cx.with_string(&pattern, |pattern| {
                            matches.next(text, pattern, prefixes, &mut poller(cx.cancel()))
                        })
                    })???;
                    let Some(index) = found else { break };
                    append_span(cx, &source, cursor..index, &mut buffer)?;
                    cx.append_string(&replacement)?;
                    cursor = index + pattern_len;
                }
                append_span(cx, &source, cursor..len, &mut buffer)
            })
        })?;
        Ok(GenericOutput::Value(result))
    }
}

fn append_span(
    cx: &mut GenericCtx<'_, '_>,
    source: &GenericValue<'_>,
    Range { mut start, end }: Range<usize>,
    buffer: &mut [u8; WORK_BYTES],
) -> Result<(), NativeFault> {
    while start < end {
        let len = cx.with_string(source, |text| {
            let next = text.floor_char_boundary(start.saturating_add(WORK_BYTES).min(end));
            let bytes = &text.as_bytes()[start..next];
            buffer[..bytes.len()].copy_from_slice(bytes);
            bytes.len()
        })?;
        // End the loan before appending: scratch growth may collect.
        cx.append_text(str::from_utf8(&buffer[..len]).expect("copied complete UTF-8 scalars"))?;
        start += len;
    }
    Ok(())
}

fn scalar_arg(cx: &mut GenericCtx<'_, '_>, index: usize) -> Result<u64, NativeFault> {
    let arg = cx.arg(index)?;
    cx.read_scalar(&arg)
}

fn build<'call, 'vm>(
    cx: &mut GenericCtx<'call, 'vm>,
    run: impl for<'inner> FnOnce(&mut GenericCtx<'inner, 'vm>) -> Result<(), NativeFault>,
) -> Result<GenericValue<'call>, NativeFault> {
    cx.with_string_builder(run).map_err(|error| match error {
        NativeFault::Heap(GcError::LayoutOverflow) => Fault::StringTooLong.into(),
        error => error,
    })
}

#[cfg(test)]
mod tests {
    use super::{Fault, checked_repeat_len};

    #[test]
    fn repeat_checks_product_and_string_layout_before_building() {
        assert!(checked_repeat_len(0, u64::MAX).is_ok());
        assert!(checked_repeat_len(1, (isize::MAX as u64).min(u64::from(u32::MAX))).is_ok());
        assert!(matches!(
            checked_repeat_len(2, u64::MAX),
            Err(Fault::StringTooLong)
        ));
        assert!(matches!(
            checked_repeat_len(2, u64::from(u32::MAX)),
            Err(Fault::StringTooLong)
        ));
    }
}
