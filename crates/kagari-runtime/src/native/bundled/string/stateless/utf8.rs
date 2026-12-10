//! Checked UTF-8 array decoding without a detached, input-sized byte buffer.

use std::str;

use crate::{
    native::{
        binding::{
            ManagedOutput, NativeArray, NativeEnum, NativeFault, NativeFn, NativeNominalSchema,
            NativeRef,
        },
        bundled::{CompactBinding, string::text::WORK_BYTES},
        generic::{GenericNativeFn, GenericParam, GenericResult},
    },
    vm::{
        Fault,
        native::{
            NativeCtx,
            enumeration::{NativeEnumField, NativeEnumVariant},
            generic::{GenericCtx, GenericOutput},
        },
    },
};

use super::{STRING, build};

impl CompactBinding {
    pub(crate) fn string_utf8_error() -> Self {
        Self::typed::<Validate>()
    }

    pub(crate) fn string_copy_utf8() -> Self {
        Self::generic::<CopyUtf8>()
    }
}

struct Utf8ErrorSchema;

impl NativeNominalSchema for Utf8ErrorSchema {
    const PACKAGE: &'static str = "kagari-alloc";
    const MODULE: &'static [&'static str] = &["string"];
    const NAME: &'static str = "Utf8Error";
}

#[derive(Debug, PartialEq, Eq)]
struct EncodingError {
    offset: usize,
    len: Option<usize>,
}

struct Validate;

impl NativeFn for Validate {
    type Args = (NativeArray<u8>,);
    type Output = Option<ManagedOutput<NativeEnum<Utf8ErrorSchema>>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (bytes,): (NativeRef<'call, NativeArray<u8>>,),
    ) -> Result<Self::Output, NativeFault> {
        let total = cx.array_len(&bytes)?;
        let mut offset = 0;
        let mut buffer = [0; WORK_BYTES];
        while offset < total {
            cx.cancel().check().map_err(|_| Fault::Cancelled)?;
            match read_chunk(&mut buffer, offset, total, |index| {
                cx.array_element(&bytes, index)?
                    .ok_or_else(|| Fault::ArrayIndexOutOfBounds.into())
            })? {
                Ok(text) => offset += text.len(),
                Err(error) => return Ok(Some(construct_error(cx, error)?)),
            }
        }
        Ok(None)
    }
}

fn construct_error(
    cx: &mut NativeCtx<'_, '_>,
    error: EncodingError,
) -> Result<ManagedOutput<NativeEnum<Utf8ErrorSchema>>, NativeFault> {
    let offset = NativeEnumField::scalar(error.offset as u64);
    if let Some(len) = error.len {
        let variant = NativeEnumVariant::new::<Utf8ErrorSchema>("InvalidSequence");
        cx.construct_enum(&variant, [offset, NativeEnumField::scalar(len as u64)])
    } else {
        let variant = NativeEnumVariant::new::<Utf8ErrorSchema>("IncompleteSequence");
        cx.construct_enum(&variant, [offset])
    }
}

struct CopyUtf8;

impl GenericNativeFn for CopyUtf8 {
    // The private Script composition instantiates T = u8; check that exact
    // scalar again while copying rather than treating a raw array as bytes.
    const PARAMETERS: &'static [GenericParam] = &[GenericParam::Array(0)];
    const RESULT: GenericResult = GenericResult::Value(STRING);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let bytes = cx.arg(0)?;
        let total = cx.array_len(&bytes)?;
        let result = build(cx, |cx| {
            let mut offset = 0;
            let mut buffer = [0; WORK_BYTES];
            while offset < total {
                cx.check_cancel()?;
                let text = read_chunk(&mut buffer, offset, total, |index| {
                    let value = cx.array_get(&bytes, index)?;
                    cx.read_scalar::<u8>(&value)
                })?
                .map_err(|_| {
                    NativeFault::Failed("expected UTF-8 validated by String::from_utf8")
                })?;
                cx.append_text(text)?;
                offset += text.len();
            }
            Ok(())
        })?;
        Ok(GenericOutput::Value(result))
    }
}

fn read_chunk(
    buffer: &mut [u8; WORK_BYTES],
    offset: usize,
    total: usize,
    mut read: impl FnMut(usize) -> Result<u8, NativeFault>,
) -> Result<Result<&str, EncodingError>, NativeFault> {
    let len = (total - offset).min(buffer.len());
    let bytes = &mut buffer[..len];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = read(offset + i)?;
    }
    let text = match str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() && offset + len < total => {
            // Retry a partial scalar at the start of the next non-final chunk.
            str::from_utf8(&bytes[..error.valid_up_to()]).expect("validated UTF-8 prefix")
        }
        Err(error) => {
            return Ok(Err(EncodingError {
                offset: offset + error.valid_up_to(),
                len: error.error_len(),
            }));
        }
    };
    Ok(Ok(text))
}

#[cfg(test)]
mod tests {
    use super::{EncodingError, WORK_BYTES, read_chunk};

    #[test]
    fn decoding_at_a_chunk_edge_keeps_first_error_offset_and_length() {
        let prefix = vec![b'a'; WORK_BYTES - 1];
        let mut buffer = [0; WORK_BYTES];
        let decode = |bytes: &[u8], buffer: &mut [u8; WORK_BYTES]| {
            let read = |i| Ok(bytes[i]);
            let first = read_chunk(buffer, 0, bytes.len(), read)
                .unwrap()
                .unwrap()
                .len();
            assert_eq!(first, prefix.len());
            read_chunk(buffer, first, bytes.len(), read)
                .unwrap()
                .map(str::to_owned)
        };
        let valid = [prefix.as_slice(), "🙂".as_bytes()].concat();
        assert_eq!(decode(&valid, &mut buffer).unwrap(), "🙂");
        for tail in [&[0xf0, 0x9f, b'A'][..], &[0xf0, 0x9f], &[0xed, 0xa0, 0x80]] {
            let invalid = [prefix.as_slice(), tail].concat();
            let expected = str::from_utf8(&invalid).unwrap_err();
            assert_eq!(
                decode(&invalid, &mut buffer),
                Err(EncodingError {
                    offset: expected.valid_up_to(),
                    len: expected.error_len(),
                })
            );
        }
    }
}
