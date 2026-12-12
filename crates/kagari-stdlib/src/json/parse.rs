//! Parse into a call-local Serde tree, then consume it into the Kagari DOM.
//! The input loan ends before any VM callback; no Rust DOM or roots persist
//! outside the native call.

use std::io::{BufReader, Error as IoError, Read, Result as IoResult};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::compact::{
    GenericCtx, GenericOutput, GenericValue, GenericVariant, NativeFault,
};
use serde_json::{Error, Value, from_reader};

use crate::collections::{hash::table::Table, vec::VecRef};

use super::{Dom, Outcome, ParseArgs, error, finish};

const READ_CHUNK_BYTES: usize = 4096;
const DEFAULT_DEPTH: u64 = 128;

pub(super) fn parse<'a>(
    cx: &mut GenericCtx<'a, '_>,
    input_limit: u64,
    limited: bool,
) -> Result<GenericOutput<'a>, NativeFault> {
    let text = cx.arg(0)?;
    let (depth, bytes) = if limited {
        let depth = cx.arg(1)?;
        let bytes = cx.arg(2)?;
        (
            cx.read_scalar::<u64>(&depth)?,
            input_limit.min(cx.read_scalar(&bytes)?),
        )
    } else {
        (DEFAULT_DEPTH, input_limit)
    };
    cx.check_cancel()?;
    let parsed = cx.with_string(&text, |text| parse_text(text, bytes, cx.cancel()))?;
    // A cancelled reader reports an I/O error. Preserve cancellation before
    // translating any recoverable syntax error.
    cx.check_cancel()?;
    let result = match parsed {
        Ok(value) if depth < DEFAULT_DEPTH && !within_depth(cx, &value, depth)? => {
            Err(Failure::DepthLimit)
        }
        other => other,
    };
    let (name, payload) = match result {
        Ok(value) => ("Ok", Variants::new(cx)?.emit(cx, value)?),
        Err(failure) => {
            let (kind, location) = match failure {
                Failure::SizeLimit => ("SizeLimit", None),
                Failure::DepthLimit => ("DepthLimit", None),
                Failure::Syntax(loc) => (
                    "Syntax",
                    (loc.line != 0).then_some([loc.offset, loc.line, loc.column]),
                ),
            };
            ("Err", error(cx, kind, location)?)
        }
    };
    finish(cx, cx.enum_variant::<Outcome, ParseArgs>(name)?, payload)
}

fn parse_text(text: &str, max_bytes: u64, cancel: &CancellationToken) -> Result<Value, Failure> {
    if text.len() as u64 > max_bytes {
        return Err(Failure::SizeLimit);
    }
    let reader = CancellableRead {
        remaining: text.as_bytes(),
        cancel,
    };
    // Serde reads one byte at a time; buffer so the token is polled at chunk boundaries.
    from_reader::<_, Value>(BufReader::with_capacity(READ_CHUNK_BYTES, reader))
        .map_err(|error| Failure::Syntax(Location::from_error(text, &error)))
}

struct CancellableRead<'a> {
    remaining: &'a [u8],
    cancel: &'a CancellationToken,
}

impl Read for CancellableRead<'_> {
    fn read(&mut self, output: &mut [u8]) -> IoResult<usize> {
        if EXECUTION_CANCELLATION {
            self.cancel
                .check()
                .map_err(|_| IoError::other("JSON parsing cancelled"))?;
        }
        let len = output.len().min(READ_CHUNK_BYTES);
        self.remaining.read(&mut output[..len])
    }
}

enum Failure {
    Syntax(Location),
    SizeLimit,
    DepthLimit,
}

#[derive(Clone, Copy, Default)]
struct Location {
    offset: u64,
    line: u64,
    column: u64,
}

impl Location {
    fn from_error(text: &str, error: &Error) -> Self {
        let (line, column) = (error.line(), error.column());
        if line == 0 {
            return Self::default();
        }
        let offset = if error.is_eof() {
            text.len()
        } else {
            let line_start: usize = text
                .split_inclusive('\n')
                .take(line - 1)
                .map(str::len)
                .sum();
            // IoRead records a consumed LF as column zero of the following line.
            line_start
                .saturating_add(column)
                .saturating_sub(1)
                .min(text.len())
        };
        Self {
            offset: offset as u64,
            line: line as u64,
            column: column as u64,
        }
    }
}

fn within_depth(
    cx: &GenericCtx<'_, '_>,
    value: &Value,
    remaining: u64,
) -> Result<bool, NativeFault> {
    cx.check_cancel()?;
    match value {
        Value::Array(values) => children_within_depth(cx, values, remaining),
        Value::Object(values) => children_within_depth(cx, values.values(), remaining),
        _ => Ok(true),
    }
}

fn children_within_depth<'a>(
    cx: &GenericCtx<'_, '_>,
    children: impl IntoIterator<Item = &'a Value>,
    remaining: u64,
) -> Result<bool, NativeFault> {
    let Some(remaining) = remaining.checked_sub(1) else {
        return Ok(false);
    };
    for child in children {
        if !within_depth(cx, child, remaining)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Resolve by name once per traversal. Declaration order is not a wire tag.
struct Variants<'a> {
    null: GenericVariant<'a>,
    boolean: GenericVariant<'a>,
    int: GenericVariant<'a>,
    uint: GenericVariant<'a>,
    float: GenericVariant<'a>,
    string: GenericVariant<'a>,
    array: GenericVariant<'a>,
    object: GenericVariant<'a>,
}

impl<'a> Variants<'a> {
    fn new(cx: &GenericCtx<'a, '_>) -> Result<Self, NativeFault> {
        Ok(Self {
            null: cx.enum_variant::<Dom, ()>("Null")?,
            boolean: cx.enum_variant::<Dom, ()>("Bool")?,
            int: cx.enum_variant::<Dom, ()>("Int")?,
            uint: cx.enum_variant::<Dom, ()>("Uint")?,
            float: cx.enum_variant::<Dom, ()>("Float")?,
            string: cx.enum_variant::<Dom, ()>("String")?,
            array: cx.enum_variant::<Dom, ()>("Array")?,
            object: cx.enum_variant::<Dom, ()>("Object")?,
        })
    }
}

impl Variants<'_> {
    fn emit<'a>(
        &self,
        cx: &mut GenericCtx<'a, '_>,
        value: Value,
    ) -> Result<GenericValue<'a>, NativeFault> {
        cx.check_cancel()?;
        let (variant, field) = match value {
            Value::Null => return cx.construct_enum(&self.null, []),
            Value::Bool(flag) => (&self.boolean, cx.scalar(flag)?),
            Value::Number(number) => {
                if let Some(value) = number.as_i64() {
                    (&self.int, cx.scalar(value)?)
                } else if let Some(value) = number.as_u64() {
                    (&self.uint, cx.scalar(value)?)
                } else {
                    (
                        &self.float,
                        cx.scalar(number.as_f64().ok_or(NativeFault::InvalidScalar)?)?,
                    )
                }
            }
            Value::String(text) => (
                &self.string,
                cx.with_string_builder(|builder| builder.append_text(&text))?,
            ),
            Value::Array(items) => {
                let owner = cx.alloc_enum_field(&self.array, 0, ())?;
                let array = VecRef::new(cx, owner.clone())?;
                for item in items {
                    cx.with_temp_scope(|entry| {
                        let child = self.emit(entry, item)?;
                        array.push(entry, &child)
                    })?;
                }
                (&self.array, owner)
            }
            Value::Object(items) => {
                let owner = cx.alloc_enum_field(&self.object, 0, ())?;
                let map = Table::map(cx, owner.clone())?;
                for (key, item) in items {
                    cx.with_temp_scope(|entry| {
                        let child = self.emit(entry, item)?;
                        let key = entry.with_string_builder(|builder| builder.append_text(&key))?;
                        map.insert(entry, &key, &child)
                    })?;
                }
                (&self.object, owner)
            }
        };
        cx.construct_enum(variant, [&field])
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "cancellation")]
    use std::io::ErrorKind;
    use std::io::Read;

    use kagari_base::cancellation::CancellationToken;

    use super::{CancellableRead, READ_CHUNK_BYTES};

    #[test]
    fn reader_bounds_the_chunk_and_applies_execution_cancellation_policy() {
        let cancel = CancellationToken::default();
        let bytes = [b' '; READ_CHUNK_BYTES + 1];
        let mut reader = CancellableRead {
            remaining: &bytes,
            cancel: &cancel,
        };
        let mut output = [0; READ_CHUNK_BYTES + 1];
        assert_eq!(reader.read(&mut output).unwrap(), READ_CHUNK_BYTES);
        cancel.cancel();
        #[cfg(feature = "cancellation")]
        {
            assert_eq!(
                reader.read(&mut output).unwrap_err().kind(),
                ErrorKind::Other
            );
            assert_eq!(reader.remaining, b" ");
        }
        #[cfg(not(feature = "cancellation"))]
        {
            assert_eq!(reader.read(&mut output).unwrap(), 1);
            assert_eq!(output[0], b' ');
            assert!(reader.remaining.is_empty());
            assert_eq!(reader.read(&mut output).unwrap(), 0);
        }
    }
}
