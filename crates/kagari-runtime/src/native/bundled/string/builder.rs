//! Checked flat String sizes and UTF-8 scalar encoding for Script byte buffers.

use crate::{
    native::{
        binding::{NativeArray, NativeFault, NativeFn, NativeRef, typed},
        bundled::{CompactBinding, ModuleOperation},
    },
    vm::{Fault, native::NativeCtx},
};

impl CompactBinding {
    pub(crate) fn write_text() -> Self {
        typed::<WriteText>().into_binding()
    }

    pub(crate) fn write_char() -> Self {
        typed::<WriteChar>().into_binding()
    }

    pub(crate) fn copy_prefix() -> Self {
        typed::<CopyPrefix>().into_binding()
    }

    pub(crate) fn string_capacity() -> Self {
        typed::<Capacity>().into_binding()
    }

    pub(crate) fn string_repeat_len() -> Self {
        typed::<RepeatLen>().into_binding()
    }
}

const MAX_BYTES: u64 = if usize::BITS > 32 {
    u32::MAX as u64
} else {
    isize::MAX as u64
};

fn checked_len(len: u64) -> Result<u64, Fault> {
    (len <= MAX_BYTES)
        .then_some(len)
        .ok_or(Fault::StringTooLong)
}

struct Capacity;

impl NativeFn for Capacity {
    type Args = (u64, u64);
    type Output = u64;

    fn call(_: &mut NativeCtx<'_, '_>, (needed, current): Self::Args) -> Result<u64, NativeFault> {
        Ok(checked_len(needed)?.max(current.saturating_mul(2).min(MAX_BYTES)))
    }
}

struct RepeatLen;

impl NativeFn for RepeatLen {
    type Args = (u64, u64);
    type Output = u64;

    fn call(_: &mut NativeCtx<'_, '_>, (len, count): Self::Args) -> Result<u64, NativeFault> {
        Ok(checked_repeat_len(len, count)?)
    }
}

fn checked_repeat_len(len: u64, count: u64) -> Result<u64, Fault> {
    checked_len(len.checked_mul(count).ok_or(Fault::StringTooLong)?)
}

type Bytes = NativeArray<u8>;

struct WriteText;

impl NativeFn for WriteText {
    type Args = (Bytes, u64, &'static str, u64, u64);
    type Output = ();

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (bytes, at, text, start, end): (
            NativeRef<'call, Bytes>,
            u64,
            NativeRef<'call, str>,
            u64,
            u64,
        ),
    ) -> Result<(), NativeFault> {
        cx.write_text(&bytes, at, &text, start, end)
    }
}

struct WriteChar;

impl NativeFn for WriteChar {
    type Args = (Bytes, u64, char);
    type Output = ();

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (bytes, at, ch): (NativeRef<'call, Bytes>, u64, char),
    ) -> Result<(), NativeFault> {
        cx.write_char(&bytes, at, ch)
    }
}

struct CopyPrefix;

impl NativeFn for CopyPrefix {
    type Args = (Bytes, Bytes, u64);
    type Output = ();

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (bytes, source, len): (NativeRef<'call, Bytes>, NativeRef<'call, Bytes>, u64),
    ) -> Result<(), NativeFault> {
        cx.copy_prefix(&bytes, &source, len)
    }
}

#[cfg(test)]
mod tests {
    use super::{Fault, checked_repeat_len};

    #[test]
    fn repeat_checks_product_and_string_layout_before_building() {
        assert_eq!(checked_repeat_len(0, u64::MAX).unwrap(), 0);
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
