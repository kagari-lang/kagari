//! Parse into a call-local Serde tree, then consume it into the Kagari DOM.
//! The input loan ends before any VM callback; no Rust DOM or roots persist
//! outside the native call.

use std::io::{BufReader, Error as IoError, Read, Result as IoResult};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::compact::{
    GenericCtx, GenericNativeFn, GenericOutput, GenericParam, GenericResult, GenericValue,
    NativeFault,
};
use kagari_types::scalar::BuiltinType;
use serde_json::{Error, Number, Value, from_reader};

use crate::json::{STRING, T, U64};

const READ_CHUNK_BYTES: usize = 4096;
const DEFAULT_DEPTH: u64 = 128;
const R: GenericParam = GenericParam::TypeParam(1);
const UNIT: GenericParam = GenericParam::Builtin(BuiltinType::Unit);

pub(super) struct Parse;

impl GenericNativeFn for Parse {
    const PARAMETERS: &'static [GenericParam] = &[
        STRING,
        STRING,
        T,
        U64,
        U64,
        GenericParam::Function {
            params: &[U64, U64, STRING],
            result: &T,
        },
        GenericParam::Function {
            params: &[T, STRING, T],
            result: &UNIT,
        },
        GenericParam::Function {
            params: &[T, U64, U64, U64, U64],
            result: &R,
        },
    ];
    const RESULT: GenericResult = GenericResult::Value(R);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let text = cx.arg(0)?;
        let depth_arg = cx.arg(3)?;
        let bytes_arg = cx.arg(4)?;
        let depth: u64 = cx.read_scalar(&depth_arg)?;
        let bytes: u64 = cx.read_scalar(&bytes_arg)?;
        cx.check_cancel()?;
        let parsed = cx.with_string(&text, |text| parse_text(text, bytes, cx.cancel()))?;
        // The reader stops Serde with an I/O error; report cancellation as a VM fault.
        cx.check_cancel()?;

        let null = cx.arg(2)?;
        let result = match parsed {
            // Serde already imposes its default recursion bound. A tighter limit
            // applies only to retained containers, before any builder callbacks.
            Ok(value) if depth < DEFAULT_DEPTH && !within_depth(cx, &value, depth)? => {
                Err(Failure::DepthLimit)
            }
            Ok(value) => {
                let projector = Projector {
                    empty: cx.arg(1)?,
                    null: &null,
                    build: cx.arg(5)?,
                    insert: cx.arg(6)?,
                };
                Ok(projector.emit(cx, value)?)
            }
            Err(error) => Err(error),
        };
        let finish = cx.arg(7)?;
        finish_result(cx, &finish, &null, result).map(GenericOutput::Value)
    }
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

fn finish_result<'call>(
    cx: &mut GenericCtx<'call, '_>,
    finish: &GenericValue<'call>,
    null: &GenericValue<'call>,
    result: Result<GenericValue<'call>, Failure>,
) -> Result<GenericValue<'call>, NativeFault> {
    cx.check_cancel()?;
    // Status ordinals match the authored finish callback; line zero is unlocated.
    let (value, kind, location) = match &result {
        Ok(value) => (value, 0u64, Location::default()),
        Err(Failure::Syntax(location)) => (null, 1, *location),
        Err(Failure::SizeLimit) => (null, 2, Location::default()),
        Err(Failure::DepthLimit) => (null, 3, Location::default()),
    };
    let kind = cx.scalar(kind)?;
    let offset = cx.scalar(location.offset)?;
    let line = cx.scalar(location.line)?;
    let column = cx.scalar(location.column)?;
    cx.invoke_closure(finish, &[value, &kind, &offset, &line, &column])
}

// Operation ordinals match the authored build callback.
enum Op {
    Bool = 0,
    Int = 1,
    Uint = 2,
    Float = 3,
    String = 4,
    Array = 5,
    Object = 6,
}

struct Projector<'a, 'call> {
    empty: GenericValue<'call>,
    null: &'a GenericValue<'call>,
    build: GenericValue<'call>,
    insert: GenericValue<'call>,
}

impl Projector<'_, '_> {
    fn emit<'scope>(
        &self,
        cx: &mut GenericCtx<'scope, '_>,
        value: Value,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let (op, bits, text) = match value {
            Value::Null => return cx.reborrow(self.null),
            Value::Bool(value) => (Op::Bool, u64::from(value), None),
            Value::Number(number) => {
                let (op, bits) = number_parts(&number)?;
                (op, bits, None)
            }
            Value::String(text) => (Op::String, 0, Some(text)),
            Value::Array(values) => {
                return self.emit_container(cx, Op::Array, values.into_iter().map(|v| (None, v)));
            }
            Value::Object(values) => {
                return self.emit_container(
                    cx,
                    Op::Object,
                    values.into_iter().map(|(key, value)| (Some(key), value)),
                );
            }
        };
        self.build(cx, op, bits, text.as_deref())
    }

    fn emit_container<'scope>(
        &self,
        cx: &mut GenericCtx<'scope, '_>,
        op: Op,
        entries: impl IntoIterator<Item = (Option<String>, Value)>,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let parent = self.build(cx, op, 0, None)?;
        for (key, value) in entries {
            cx.check_cancel()?;
            cx.with_temp_scope(|entry| {
                let child = self.emit(entry, value)?;
                let key = self.text(entry, key.as_deref())?;
                let parent = entry.reborrow(&parent)?;
                // The Unit callback updates the parent without returning its growing graph.
                entry.invoke_closure(&self.insert, &[&parent, &key, &child])?;
                Ok(())
            })?;
        }
        Ok(parent)
    }

    fn build<'scope>(
        &self,
        cx: &mut GenericCtx<'scope, '_>,
        op: Op,
        bits: u64,
        text: Option<&str>,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        let op = cx.scalar(op as u64)?;
        let bits = cx.scalar(bits)?;
        let text = self.text(cx, text)?;
        cx.invoke_closure(&self.build, &[&op, &bits, &text])
    }

    fn text<'scope>(
        &self,
        cx: &mut GenericCtx<'scope, '_>,
        text: Option<&str>,
    ) -> Result<GenericValue<'scope>, NativeFault> {
        match text {
            Some(text) => cx.with_string_builder(|builder| builder.append_text(text)),
            None => cx.reborrow(&self.empty),
        }
    }
}

fn number_parts(number: &Number) -> Result<(Op, u64), NativeFault> {
    if let Some(value) = number.as_i64() {
        return Ok((Op::Int, u64::from_ne_bytes(value.to_ne_bytes())));
    }
    if let Some(value) = number.as_u64() {
        return Ok((Op::Uint, value));
    }
    number
        .as_f64()
        .map(|value| (Op::Float, value.to_bits()))
        .ok_or(NativeFault::InvalidScalar)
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
