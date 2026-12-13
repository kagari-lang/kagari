//! Whole-input searches use Rust's allocation-free literal matcher.

mod case;
mod utf8;

#[cfg(test)]
mod quota;

use crate::{
    native::{
        binding::{NativeFault, NativeFn, NativeRef, typed},
        bundled::{CompactBinding, ModuleOperation},
    },
    vm::native::NativeCtx,
};

use super::text;

impl CompactBinding {
    pub(crate) fn string_find() -> Self {
        typed::<Find<false>>().into_binding()
    }

    pub(crate) fn string_rfind() -> Self {
        typed::<Find<true>>().into_binding()
    }

    pub(crate) fn string_find_from() -> Self {
        typed::<FindFrom>().into_binding()
    }

    pub(crate) fn string_get_slice() -> Self {
        typed::<GetSlice>().into_binding()
    }
}

struct Find<const REVERSE: bool>;

impl<const REVERSE: bool> NativeFn for Find<REVERSE> {
    type Args = (&'static str, &'static str);
    type Output = Option<u64>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, pattern): (NativeRef<'call, str>, NativeRef<'call, str>),
    ) -> Result<Self::Output, NativeFault> {
        let source = cx.string(&source)?;
        let pattern = cx.string(&pattern)?;
        let found = if REVERSE {
            source.rfind(pattern)
        } else {
            source.find(pattern)
        };
        Ok(found.map(|index| index as u64))
    }
}

struct FindFrom;

impl NativeFn for FindFrom {
    type Args = (&'static str, &'static str, u64);
    type Output = Option<u64>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, pattern, offset): (NativeRef<'call, str>, NativeRef<'call, str>, u64),
    ) -> Result<Self::Output, NativeFault> {
        let source = cx.string(&source)?;
        let tail = usize::try_from(offset)
            .ok()
            .and_then(|start| source.get(start..))
            .ok_or(NativeFault::Failed("invalid String search offset"))?;
        Ok(tail
            .find(cx.string(&pattern)?)
            .map(|index| offset + index as u64))
    }
}

struct GetSlice;

impl NativeFn for GetSlice {
    type Args = (&'static str, u64, u64);
    type Output = Option<text::Output>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, start, end): (NativeRef<'call, str>, u64, u64),
    ) -> Result<Self::Output, NativeFault> {
        text::get_slice(cx.string(&source)?, start, end)
            .map(|range| text::copy(cx, &source, range))
            .transpose()
    }
}
