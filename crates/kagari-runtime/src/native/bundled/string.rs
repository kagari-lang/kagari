//! Exact Compact adapters for the packaged `String` methods.

pub(super) mod builder;
mod cursor;
mod stateless;
mod text;

#[cfg(test)]
mod tests;

use std::cmp::Ordering;

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;

use crate::{
    native::binding::{
        ManagedOutput, NativeBindings, NativeEnum, NativeFault, NativeFn, NativeNominalSchema,
        NativeRef,
    },
    vm::{
        Fault,
        native::{NativeCtx, enumeration::NativeEnumVariant},
    },
};

use super::{CompactBinding, Installer};

impl CompactBinding {
    pub(crate) fn string_cmp() -> Self {
        Self::typed::<Compare>()
    }

    pub(crate) fn string_partial_cmp() -> Self {
        Self::typed::<PartialCompare>()
    }

    pub(crate) fn string_length() -> Self {
        Self(Installer::Exact(NativeBindings::bind_string_length))
    }

    pub(crate) fn string_is_empty() -> Self {
        Self::typed::<IsEmpty>()
    }

    pub(crate) fn string_contains() -> Self {
        Self::typed::<Contains>()
    }

    pub(crate) fn string_starts_with() -> Self {
        Self::typed::<Affix<false>>()
    }

    pub(crate) fn string_ends_with() -> Self {
        Self::typed::<Affix<true>>()
    }

    pub(crate) fn string_is_char_boundary() -> Self {
        Self::typed::<IsCharBoundary>()
    }

    pub(crate) fn string_char_count() -> Self {
        Self::typed::<CharCount>()
    }

    pub(crate) fn string_slice() -> Self {
        Self::typed::<Slice>()
    }

    pub(crate) fn string_trim() -> Self {
        Self::typed::<Trim<true, true>>()
    }

    pub(crate) fn string_trim_start() -> Self {
        Self::typed::<Trim<true, false>>()
    }

    pub(crate) fn string_trim_end() -> Self {
        Self::typed::<Trim<false, true>>()
    }

    pub(crate) fn string_replace() -> Self {
        Self::typed::<Replace>()
    }
}

struct OrderingSchema;

impl NativeNominalSchema for OrderingSchema {
    const PACKAGE: &'static str = "kagari-core";
    const MODULE: &'static [&'static str] = &["cmp"];
    const NAME: &'static str = "Ordering";
}

struct Compare;

impl NativeFn for Compare {
    type Args = (&'static str, &'static str);
    type Output = ManagedOutput<NativeEnum<OrderingSchema>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (left, right): (NativeRef<'call, str>, NativeRef<'call, str>),
    ) -> Result<Self::Output, NativeFault> {
        let order = text::compare(
            cx.string(&left)?,
            cx.string(&right)?,
            &mut poller(cx.cancel()),
        )?;
        let variant = NativeEnumVariant::new::<OrderingSchema>(match order {
            Ordering::Less => "Less",
            Ordering::Equal => "Equal",
            Ordering::Greater => "Greater",
        });
        cx.construct_enum::<OrderingSchema, (), 0>(&variant, [])
    }
}

struct PartialCompare;

impl NativeFn for PartialCompare {
    type Args = <Compare as NativeFn>::Args;
    type Output = Option<<Compare as NativeFn>::Output>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        args: (NativeRef<'call, str>, NativeRef<'call, str>),
    ) -> Result<Self::Output, NativeFault> {
        Compare::call(cx, args).map(Some)
    }
}

struct IsEmpty;

impl NativeFn for IsEmpty {
    type Args = (&'static str,);
    type Output = bool;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source,): (NativeRef<'call, str>,),
    ) -> Result<bool, NativeFault> {
        Ok(cx.string(&source)?.is_empty())
    }
}

struct Contains;

impl NativeFn for Contains {
    type Args = (&'static str, &'static str);
    type Output = bool;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, pattern): (NativeRef<'call, str>, NativeRef<'call, str>),
    ) -> Result<bool, NativeFault> {
        Ok(text::find(
            cx.string(&source)?,
            cx.string(&pattern)?,
            &mut poller(cx.cancel()),
        )?
        .is_some())
    }
}

struct Affix<const SUFFIX: bool>;

impl<const SUFFIX: bool> NativeFn for Affix<SUFFIX> {
    type Args = (&'static str, &'static str);
    type Output = bool;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, pattern): (NativeRef<'call, str>, NativeRef<'call, str>),
    ) -> Result<bool, NativeFault> {
        Ok(text::affix(
            cx.string(&source)?,
            cx.string(&pattern)?,
            SUFFIX,
            &mut poller(cx.cancel()),
        )?)
    }
}

struct IsCharBoundary;

impl NativeFn for IsCharBoundary {
    type Args = (&'static str, u64);
    type Output = bool;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, index): (NativeRef<'call, str>, u64),
    ) -> Result<bool, NativeFault> {
        let source = cx.string(&source)?;
        Ok(usize::try_from(index).is_ok_and(|index| source.is_char_boundary(index)))
    }
}

struct CharCount;

impl NativeFn for CharCount {
    type Args = (&'static str,);
    type Output = u64;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source,): (NativeRef<'call, str>,),
    ) -> Result<u64, NativeFault> {
        Ok(text::char_count(
            cx.string(&source)?,
            &mut poller(cx.cancel()),
        )?)
    }
}

struct Slice;

impl NativeFn for Slice {
    type Args = (&'static str, u64, u64);
    type Output = String;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, start, end): (NativeRef<'call, str>, u64, u64),
    ) -> Result<String, NativeFault> {
        let slice = text::slice(cx.string(&source)?, start, end)?;
        Ok(text::copy(slice, &mut poller(cx.cancel()))?)
    }
}

struct Trim<const START: bool, const END: bool>;

impl<const START: bool, const END: bool> NativeFn for Trim<START, END> {
    type Args = (&'static str,);
    type Output = String;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source,): (NativeRef<'call, str>,),
    ) -> Result<String, NativeFault> {
        let poll = &mut poller(cx.cancel());
        let trimmed = text::trim(cx.string(&source)?, START, END, poll)?;
        Ok(text::copy(trimmed, poll)?)
    }
}

struct Replace;

type TextTrio<'call> = (
    NativeRef<'call, str>,
    NativeRef<'call, str>,
    NativeRef<'call, str>,
);

impl NativeFn for Replace {
    type Args = (&'static str, &'static str, &'static str);
    type Output = String;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source, from, to): TextTrio<'call>,
    ) -> Result<String, NativeFault> {
        Ok(text::replace(
            cx.string(&source)?,
            cx.string(&from)?,
            cx.string(&to)?,
            &mut poller(cx.cancel()),
        )?)
    }
}

fn poller(cancel: &CancellationToken) -> impl FnMut() -> Result<(), Fault> + '_ {
    // The borrowed strings live in the outgoing reference bank. Poll only the
    // token here, never a collecting safepoint while a heap string is lent out.
    || {
        if EXECUTION_CANCELLATION {
            cancel.check().map_err(|_| Fault::Cancelled)?;
        }
        Ok(())
    }
}
