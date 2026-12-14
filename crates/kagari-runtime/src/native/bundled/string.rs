//! Exact Compact adapters for the packaged `String` methods.

mod builder;
mod cursor;
mod stateless;
mod text;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use kagari_types::{callable::Signature, language::binding, scalar::BuiltinType, ty::Ty};

use crate::{
    native::binding::{
        NativeEnum, NativeFault, NativeFn, NativeNominalSchema, NativeOutput, NativeRef, Operation,
        ReferenceType, ResultEncoding, typed,
    },
    vm::native::NativeCtx,
};

use super::{CompactBinding, ModuleOperation};

impl CompactBinding {
    pub(crate) fn string_cmp() -> Self {
        comparison(NativeEnum::<OrderingSchema>::ty())
    }

    pub(crate) fn string_partial_cmp() -> Self {
        comparison(binding::option(NativeEnum::<OrderingSchema>::ty()))
    }

    pub(crate) fn string_is_empty() -> Self {
        typed::<IsEmpty>().into_binding()
    }

    pub(crate) fn string_contains() -> Self {
        typed::<Contains>().into_binding()
    }

    pub(crate) fn string_starts_with() -> Self {
        typed::<Affix<false>>().into_binding()
    }

    pub(crate) fn string_ends_with() -> Self {
        typed::<Affix<true>>().into_binding()
    }

    pub(crate) fn string_is_char_boundary() -> Self {
        typed::<IsCharBoundary>().into_binding()
    }

    pub(crate) fn string_char_count() -> Self {
        typed::<CharCount>().into_binding()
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

// Both methods have a total order. The linked result selects whether the
// caller expects Ordering directly or the Some variant of Option<Ordering>.
fn comparison(result: Ty) -> CompactBinding {
    let signature = Signature {
        params: vec![Ty::builtin(BuiltinType::String); 2],
        result,
    };
    Operation::bound(
        signature,
        Arc::new(|cx, [base, _]| {
            let left = cx.string_at(base)?;
            let right = cx.string_at(base + 1)?;
            Ok(NativeOutput::Ordering(left.cmp(right)))
        }),
        ResultEncoding::Ordering,
    )
    .into_binding()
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
        Ok(cx.string(&source)?.contains(cx.string(&pattern)?))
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
        let source = cx.string(&source)?;
        let pattern = cx.string(&pattern)?;
        Ok(if SUFFIX {
            source.ends_with(pattern)
        } else {
            source.starts_with(pattern)
        })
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
        Ok(cx.string(&source)?.chars().count() as u64)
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
