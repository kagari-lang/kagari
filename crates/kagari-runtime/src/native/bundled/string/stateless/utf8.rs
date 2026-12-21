//! Validate scalar-array bytes before exposing text, including builder snapshots.

use std::str;

use crate::{
    native::{
        binding::{
            ManagedOutput, NativeArray, NativeEnum, NativeFault, NativeFn, NativeNominalSchema,
            NativeRef, typed,
        },
        bundled::{CompactBinding, ModuleOperation, string::text},
    },
    vm::{
        Fault,
        native::{
            NativeCtx,
            enumeration::{NativeEnumField, NativeEnumVariant},
        },
    },
};

impl CompactBinding {
    pub(crate) fn string_utf8_error() -> Self {
        typed::<Validate>().into_binding()
    }

    pub(crate) fn string_copy_utf8() -> Self {
        typed::<CopyUtf8>().into_binding()
    }
}

struct Utf8ErrorSchema;

impl NativeNominalSchema for Utf8ErrorSchema {
    const PACKAGE: &'static str = "kagari-alloc";
    const MODULE: &'static [&'static str] = &["string"];
    const NAME: &'static str = "Utf8Error";
}

struct Validate;

impl NativeFn for Validate {
    type Args = (NativeArray<u8>,);
    type Output = Option<ManagedOutput<NativeEnum<Utf8ErrorSchema>>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (bytes,): (NativeRef<'call, NativeArray<u8>>,),
    ) -> Result<Self::Output, NativeFault> {
        str::from_utf8(cx.bytes(&bytes)?)
            .err()
            .map(|error| construct_error(cx, error))
            .transpose()
    }
}

fn construct_error(
    cx: &mut NativeCtx<'_, '_>,
    error: str::Utf8Error,
) -> Result<ManagedOutput<NativeEnum<Utf8ErrorSchema>>, NativeFault> {
    let offset = NativeEnumField::scalar(error.valid_up_to() as u64);
    if let Some(len) = error.error_len() {
        let variant = NativeEnumVariant::new::<Utf8ErrorSchema>("InvalidSequence");
        cx.construct_enum(&variant, [offset, NativeEnumField::scalar(len as u64)])
    } else {
        let variant = NativeEnumVariant::new::<Utf8ErrorSchema>("IncompleteSequence");
        cx.construct_enum(&variant, [offset])
    }
}

struct CopyUtf8;

impl NativeFn for CopyUtf8 {
    type Args = (NativeArray<u8>, u64);
    type Output = text::Output;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (bytes, len): (NativeRef<'call, NativeArray<u8>>, u64),
    ) -> Result<Self::Output, NativeFault> {
        let len = usize::try_from(len).map_err(|_| Fault::StringTooLong)?;
        if len > cx.array_len(&bytes)? {
            return Err(Fault::ArrayIndexOutOfBounds.into());
        }
        cx.build_string(len, |cx, output| {
            // Allocation may collect. Reborrow the rooted, fixed-size
            // array after admission. Its checked extent cannot change.
            let source = &cx.bytes(&bytes)?[..len];
            output.push(
                str::from_utf8(source)
                    .map_err(|_| NativeFault::Failed("expected a valid UTF-8 prefix"))?,
            );
            Ok(())
        })
    }
}
