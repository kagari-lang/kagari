//! Exact Compact adapters for the packaged `String` methods.

mod builder;
mod cursor;
mod stateless;
mod text;

#[cfg(test)]
mod tests;

use kagari_types::language::binding;

use crate::{
    native::binding::{
        NativeEnum, NativeFault, NativeFn, NativeNominalSchema, NativeRef, Operation,
        ReferenceType, typed,
    },
    vm::native::NativeCtx,
};

use super::{CompactBinding, ModuleOperation};

impl CompactBinding {
    pub(crate) fn string_cmp() -> Self {
        Operation::string_compare(NativeEnum::<OrderingSchema>::ty()).into_binding()
    }

    pub(crate) fn string_partial_cmp() -> Self {
        Operation::string_compare(binding::option(NativeEnum::<OrderingSchema>::ty()))
            .into_binding()
    }

    pub(crate) fn string_contains() -> Self {
        typed::<Contains>().into_binding()
    }

    pub(crate) fn string_slice() -> Self {
        Operation::string_slice::<Slice>().into_binding()
    }

    pub(crate) fn string_trim() -> Self {
        typed::<Trim<true, true>>().into_binding()
    }

    pub(crate) fn string_trim_start() -> Self {
        typed::<Trim<true, false>>().into_binding()
    }

    pub(crate) fn string_trim_end() -> Self {
        typed::<Trim<false, true>>().into_binding()
    }
}

struct OrderingSchema;

impl NativeNominalSchema for OrderingSchema {
    const PACKAGE: &'static str = "kagari-core";
    const MODULE: &'static [&'static str] = &["cmp"];
    const NAME: &'static str = "Ordering";
}

struct Contains;

impl NativeFn for Contains {
    type Args = (&'static str, &'static str);
    type Output = bool;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, pattern): (NativeRef<'call, str>, NativeRef<'call, str>),
    ) -> Result<bool, NativeFault> {
        Ok(cx.string(&source)?.contains(cx.string(&pattern)?))
    }
}

struct Slice;

impl NativeFn for Slice {
    type Args = (&'static str, u64, u64);
    type Output = text::Output;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, start, end): (NativeRef<'call, str>, u64, u64),
    ) -> Result<Self::Output, NativeFault> {
        let range = text::slice(cx.string(&source)?, start, end)?;
        text::copy(cx, &source, range)
    }
}

struct Trim<const START: bool, const END: bool>;

impl<const START: bool, const END: bool> NativeFn for Trim<START, END> {
    type Args = (&'static str,);
    type Output = text::Output;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source,): (NativeRef<'call, str>,),
    ) -> Result<Self::Output, NativeFault> {
        let input = cx.string(&source)?;
        let tail = if START { input.trim_start() } else { input };
        let start = input.len() - tail.len();
        let len = if END {
            tail.trim_end().len()
        } else {
            tail.len()
        };
        text::copy(cx, &source, start..start + len)
    }
}
