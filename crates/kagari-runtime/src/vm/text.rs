//! Scalar formatting and cooperative UTF-8 operations.

use kagari_types::scalar::BuiltinType;
use std::{cmp::Ordering, fmt};

use kagari_exec::heap::TEXT_BATCH_BYTES;

pub(crate) fn write_scalar(
    output: &mut impl fmt::Write,
    kind: BuiltinType,
    bits: u64,
    debug: bool,
) -> fmt::Result {
    match kind {
        BuiltinType::Unit => output.write_str("()"),
        BuiltinType::Bool => write!(output, "{}", bits != 0),
        BuiltinType::Char => {
            let value = u32::try_from(bits)
                .ok()
                .and_then(char::from_u32)
                .ok_or(fmt::Error)?;
            if debug {
                write!(output, "{value:?}")
            } else {
                output.write_char(value)
            }
        }
        BuiltinType::I8 | BuiltinType::I16 | BuiltinType::I32 | BuiltinType::I64 => {
            write!(output, "{}", bits as i64)
        }
        BuiltinType::U8 | BuiltinType::U16 | BuiltinType::U32 | BuiltinType::U64 => {
            write!(output, "{bits}")
        }
        BuiltinType::F32 => write!(output, "{}", f32::from_bits(bits as u32)),
        BuiltinType::F64 => write!(output, "{}", f64::from_bits(bits)),
        BuiltinType::String | BuiltinType::Never => Err(fmt::Error),
    }
}

pub(crate) fn write_debug_string(output: &mut impl fmt::Write, mut input: &str) -> fmt::Result {
    output.write_char('"')?;
    while !input.is_empty() {
        // Flush printable runs at UTF-8 boundaries so the writer can poll even
        // when the input contains no escaped characters.
        let end = input.floor_char_boundary(input.len().min(TEXT_BATCH_BYTES));
        let (batch, rest) = input.split_at(end);
        let mut printable = 0;
        for (offset, ch) in batch.char_indices() {
            let escape = ch.escape_debug();
            // Quotes within String Debug are double quotes. Rust also escapes
            // apostrophes when formatting a single char as a literal.
            if escape.len() == 1 || ch == '\'' {
                continue;
            }
            output.write_str(&batch[printable..offset])?;
            write!(output, "{escape}")?;
            printable = offset + ch.len_utf8();
        }
        output.write_str(&batch[printable..])?;
        input = rest;
    }
    output.write_char('"')
}

pub(crate) fn compare_utf8<E>(
    left: &str,
    right: &str,
    mut poll: impl FnMut() -> Result<(), E>,
) -> Result<Ordering, E> {
    let left = left.as_bytes();
    let right = right.as_bytes();
    for (index, (a, b)) in left
        .chunks(TEXT_BATCH_BYTES)
        .zip(right.chunks(TEXT_BATCH_BYTES))
        .enumerate()
    {
        if index != 0 {
            poll()?;
        }
        let order = a.cmp(b);
        if order != Ordering::Equal {
            return Ok(order);
        }
    }
    Ok(left.len().cmp(&right.len()))
}

#[cfg(test)]
mod tests {
    use super::{TEXT_BATCH_BYTES, compare_utf8, write_debug_string};
    use std::{cmp::Ordering, fmt};

    #[test]
    fn string_debug_writes_bounded_utf8_chunks_with_exact_escaping() {
        #[derive(Default)]
        struct Bounded(String);

        impl fmt::Write for Bounded {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                assert!(text.len() <= TEXT_BATCH_BYTES);
                self.0.push_str(text);
                Ok(())
            }
        }

        let prefix = "a".repeat(TEXT_BATCH_BYTES - 1);
        let input = format!("{prefix}🦀'\\\"\nq\u{0301}");
        let mut output = Bounded::default();
        write_debug_string(&mut output, &input).unwrap();
        assert_eq!(output.0, format!("{input:?}"));
    }

    #[test]
    fn utf8_comparison_checks_cancellation_before_the_differing_chunk() {
        // The first chunk ends just inside the strings' shared UTF-8 prefix.
        let prefix = "a".repeat(TEXT_BATCH_BYTES - 1);
        let left = format!("{prefix}🦀");
        let right = format!("{prefix}🦁");
        let never_cancel = || Ok::<(), ()>(());
        assert_eq!(
            compare_utf8(&left, &right, never_cancel),
            Ok(Ordering::Less)
        );
        assert_eq!(
            compare_utf8(&left, &right, || Err("cancelled")),
            Err("cancelled")
        );
        assert_eq!(
            compare_utf8(&left, &left, never_cancel),
            Ok(Ordering::Equal)
        );
    }
}
