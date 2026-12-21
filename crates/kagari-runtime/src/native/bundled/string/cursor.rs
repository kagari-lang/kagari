//! Stateless byte and scalar lookups. Script owns the source and commits progress.

#[cfg(test)]
mod tests;

use crate::{
    native::{
        binding::{INVALID_OFFSET, NativeFault, NativeFn, NativeRef, typed},
        bundled::{CompactBinding, ModuleOperation},
    },
    vm::native::NativeCtx,
};

impl CompactBinding {
    pub(crate) fn string_word_start() -> Self {
        typed::<WordBoundary<true>>().into_binding()
    }

    pub(crate) fn string_word_end() -> Self {
        typed::<WordBoundary<false>>().into_binding()
    }
}

fn tail(source: &str, offset: u64) -> Result<&str, NativeFault> {
    let offset = usize::try_from(offset).map_err(|_| INVALID_OFFSET)?;
    source.get(offset..).ok_or(INVALID_OFFSET)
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
