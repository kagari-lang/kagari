//! Checked flat String sizes and UTF-8 scalar encoding for Script byte buffers.

use crate::{
    native::{
        binding::{NativeFault, NativeFn, typed},
        bundled::{CompactBinding, ModuleOperation},
    },
    vm::{Fault, native::NativeCtx},
};

impl CompactBinding {
    pub(crate) fn string_capacity() -> Self {
        typed::<Capacity>().into_binding()
    }

    pub(crate) fn string_repeat_len() -> Self {
        typed::<RepeatLen>().into_binding()
    }

    pub(crate) fn string_char_byte() -> Self {
        typed::<CharByte>().into_binding()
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

struct CharByte;

impl NativeFn for CharByte {
    type Args = (char, u64);
    type Output = u8;

    fn call(_: &mut NativeCtx<'_, '_>, (ch, index): Self::Args) -> Result<u8, NativeFault> {
        let mut bytes = [0; char::MAX_LEN_UTF8];
        let encoded = ch.encode_utf8(&mut bytes);
        usize::try_from(index)
            .ok()
            .and_then(|i| encoded.as_bytes().get(i))
            .copied()
            .ok_or(NativeFault::Failed("invalid UTF-8 scalar byte offset"))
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
