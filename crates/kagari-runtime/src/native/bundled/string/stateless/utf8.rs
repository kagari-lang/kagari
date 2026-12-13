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

// Bound staging for scalar-array reads; a split scalar is retried in full.
const WORK_BYTES: usize = 4096;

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
        decode(cx, &bytes, total, |_| {})?
            .map(|error| construct_error(cx, error))
            .transpose()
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
            if decode(cx, &bytes, len, |part| output.push(part))?.is_some() {
                return Err(NativeFault::Failed("expected a valid UTF-8 prefix"));
            }
            Ok(())
        })
    }
}

fn decode<'call>(
    cx: &NativeCtx<'call, '_>,
    bytes: &NativeRef<'call, NativeArray<u8>>,
    total: usize,
    mut emit: impl FnMut(&str),
) -> Result<Option<EncodingError>, NativeFault> {
    let mut offset = 0;
    let mut buffer = [0; WORK_BYTES];
    while offset < total {
        match read_chunk(&mut buffer, offset, total, |index| {
            cx.array_element(bytes, index)?
                .ok_or_else(|| Fault::ArrayIndexOutOfBounds.into())
        })? {
            Ok(text) => {
                emit(text);
                offset += text.len();
            }
            Err(error) => return Ok(Some(error)),
        }
    }
    Ok(None)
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
