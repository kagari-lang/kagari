//! Stateless byte and scalar lookups. Script owns the source and commits progress.

#[cfg(test)]
mod tests;

use crate::{
    native::{
        binding::{NativeFault, NativeFn, NativeRef, typed},
        bundled::{CompactBinding, ModuleOperation},
    },
    vm::native::NativeCtx,
};

impl CompactBinding {
    pub(crate) fn string_byte_at() -> Self {
        typed::<ByteAt>().into_binding()
    }

    pub(crate) fn string_char_at() -> Self {
        typed::<CharAt>().into_binding()
    }

    pub(crate) fn string_char_width() -> Self {
        typed::<CharWidth>().into_binding()
    }

    pub(crate) fn string_word_start() -> Self {
        typed::<WordBoundary<true>>().into_binding()
    }

    pub(crate) fn string_word_end() -> Self {
        typed::<WordBoundary<false>>().into_binding()
    }
}

const INVALID_OFFSET: NativeFault = NativeFault::Failed("invalid String cursor offset");

struct ByteAt;

impl NativeFn for ByteAt {
    type Args = (&'static str, u64);
    type Output = u8;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, offset): (NativeRef<'call, str>, u64),
    ) -> Result<u8, NativeFault> {
        let offset = usize::try_from(offset).map_err(|_| INVALID_OFFSET)?;
        cx.string(&source)?
            .as_bytes()
            .get(offset)
            .copied()
            .ok_or(INVALID_OFFSET)
    }
}

fn tail(source: &str, offset: u64) -> Result<&str, NativeFault> {
    let offset = usize::try_from(offset).map_err(|_| INVALID_OFFSET)?;
    source.get(offset..).ok_or(INVALID_OFFSET)
}

struct CharAt;

impl NativeFn for CharAt {
    type Args = (&'static str, u64);
    type Output = char;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, offset): (NativeRef<'call, str>, u64),
    ) -> Result<char, NativeFault> {
        tail(cx.string(&source)?, offset)?
            .chars()
            .next()
            .ok_or(INVALID_OFFSET)
    }
}

struct CharWidth;

impl NativeFn for CharWidth {
    type Args = (char,);
    type Output = u64;

    fn call(_: &mut NativeCtx<'_, '_>, (ch,): (char,)) -> Result<u64, NativeFault> {
        Ok(ch.len_utf8() as u64)
    }
}

struct WordBoundary<const START: bool>;

impl<const START: bool> NativeFn for WordBoundary<START> {
    type Args = (&'static str, u64);
    type Output = u64;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, offset): (NativeRef<'call, str>, u64),
    ) -> Result<u64, NativeFault> {
        let rest = tail(cx.string(&source)?, offset)?;
        let skip = if START {
            rest.len() - rest.trim_start().len()
        } else {
            rest.find(char::is_whitespace).unwrap_or(rest.len())
        };
        Ok(offset + skip as u64)
    }
}
