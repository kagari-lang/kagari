//! Bounded serialization of the authored JSON DOM through checked callbacks.

use std::{
    io::{Error as IoError, Result as IoResult, Write},
    str,
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::compact::{
    GenericCtx, GenericNativeFn, GenericOutput, GenericParam, GenericResult, GenericValue,
    NativeFault,
};
use serde::Serialize;
use serde_json::{Map, Number, Serializer, Value, ser::PrettyFormatter};

use crate::json::{BOOL, STRING, T, U64};

const K: GenericParam = GenericParam::TypeParam(1);
const R: GenericParam = GenericParam::TypeParam(2);
const MAX_DEPTH: usize = 128;
const INDENT: [u8; 16] = [b' '; 16];

const fn closure(params: &'static [GenericParam], result: &'static GenericParam) -> GenericParam {
    GenericParam::Function { params, result }
}

pub(super) struct WriteJson;

impl GenericNativeFn for WriteJson {
    const PARAMETERS: &'static [GenericParam] = &[
        T,
        STRING,
        BOOL,
        U64,
        closure(&[T, BOOL], &U64),
        closure(&[T], &STRING),
        closure(&[T, U64], &T),
        closure(&[T], &K),
        closure(&[K, U64], &STRING),
        closure(&[T, STRING], &T),
        closure(&[T, BOOL], &BOOL),
        closure(&[U64, STRING], &R),
        U64,
    ];
    const RESULT: GenericResult = GenericResult::Value(R);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        cx.check_cancel()?;
        let pretty = cx.arg(2)?;
        let indent = if cx.read_scalar::<bool>(&pretty)? {
            let width = cx.arg(3)?;
            let width = cx.read_scalar::<u64>(&width)?;
            if width > INDENT.len() as u64 {
                return Err(NativeFault::Failed("invalid JSON indentation"));
            }
            Some(&INDENT[..width as usize])
        } else {
            None
        };
        let limit = cx.arg(12)?;
        let limit = usize::try_from(cx.read_scalar::<u64>(&limit)?).unwrap_or(usize::MAX);
        let bytes = if limit == 0 {
            Err(Stop::Size)
        } else {
            let value = cx.with_temp_scope(|stage| {
                let root = stage.arg(0)?;
                let mut staging = Staging {
                    remaining: limit - 1,
                    info: stage.arg(4)?,
                    text: stage.arg(5)?,
                    indexed: stage.arg(6)?,
                    keys: stage.arg(7)?,
                    key_at: stage.arg(8)?,
                    lookup: stage.arg(9)?,
                    path: stage.arg(10)?,
                };
                Ok(staging.value(stage, &root, 0))
            })?;
            value.and_then(|value| encode(cx, &value, indent, limit))
        };
        cx.check_cancel()?;
        let (status, text) = match bytes {
            Ok(bytes) => {
                let text = str::from_utf8(&bytes)
                    .map_err(|_| NativeFault::Failed("serde_json emitted invalid UTF-8"))?;
                (
                    0_u64,
                    cx.with_string_builder(|builder| builder.append_text(text))?,
                )
            }
            Err(Stop::Size) => (1, cx.arg(1)?),
            Err(Stop::Depth) => (2, cx.arg(1)?),
            Err(Stop::Cycle) => (3, cx.arg(1)?),
            Err(Stop::Native(error)) => return Err(error),
        };
        cx.check_cancel()?;
        let status = cx.scalar(status)?;
        let finish = cx.arg(11)?;
        cx.invoke_closure(&finish, &[&status, &text])
            .map(GenericOutput::Value)
    }
}

enum Stop {
    Size,
    Depth,
    Cycle,
    Native(NativeFault),
}

impl From<NativeFault> for Stop {
    fn from(error: NativeFault) -> Self {
        Self::Native(error)
    }
}

struct Staging<'call> {
    remaining: usize,
    info: GenericValue<'call>,
    text: GenericValue<'call>,
    indexed: GenericValue<'call>,
    keys: GenericValue<'call>,
    key_at: GenericValue<'call>,
    lookup: GenericValue<'call>,
    path: GenericValue<'call>,
}

impl Staging<'_> {
    fn charge(&mut self, bytes: usize) -> Result<(), Stop> {
        self.remaining = self.remaining.checked_sub(bytes).ok_or(Stop::Size)?;
        Ok(())
    }

    fn info<'scope>(
        &self,
        cx: &mut GenericCtx<'scope, '_>,
        value: &GenericValue<'scope>,
        payload: bool,
    ) -> Result<u64, NativeFault> {
        let payload = cx.scalar(payload)?;
        let info = cx.invoke_closure(&self.info, &[value, &payload])?;
        cx.read_scalar(&info)
    }

    fn path<'scope>(
        &self,
        cx: &mut GenericCtx<'scope, '_>,
        value: &GenericValue<'scope>,
        push: bool,
    ) -> Result<bool, NativeFault> {
        let push = cx.scalar(push)?;
        let changed = cx.invoke_closure(&self.path, &[value, &push])?;
        cx.read_scalar(&changed)
    }

    fn copy_text(
        &mut self,
        cx: &GenericCtx<'_, '_>,
        value: &GenericValue<'_>,
        extra: usize,
    ) -> Result<String, Stop> {
        cx.with_string(value, |text| {
            self.charge(text.len().saturating_add(extra))?;
            Ok(text.to_owned())
        })?
    }

    fn value<'scope>(
        &mut self,
        cx: &mut GenericCtx<'scope, '_>,
        value: &GenericValue<'scope>,
        depth: usize,
    ) -> Result<Value, Stop> {
        cx.check_cancel()?;
        match self.info(cx, value, false)? {
            0 => {
                self.charge(3)?;
                Ok(Value::Null)
            }
            tag @ (1 | 2) => {
                self.charge(if tag == 1 { 4 } else { 3 })?;
                Ok(Value::Bool(tag == 2))
            }
            3 => Ok(Value::from(self.info(cx, value, true)? as i64)),
            4 => Ok(Value::from(self.info(cx, value, true)?)),
            5 => {
                let number = f64::from_bits(self.info(cx, value, true)?);
                if let Some(number) = Number::from_f64(number) {
                    Ok(Value::Number(number))
                } else {
                    self.charge(3)?;
                    Ok(Value::Null)
                }
            }
            6 => {
                let text = cx.invoke_closure(&self.text, &[value])?;
                Ok(Value::String(self.copy_text(cx, &text, 1)?))
            }
            tag @ (7 | 8) => self.container(cx, value, depth, tag == 8),
            _ => Err(NativeFault::Failed("invalid JSON value tag").into()),
        }
    }

    fn container<'scope>(
        &mut self,
        cx: &mut GenericCtx<'scope, '_>,
        value: &GenericValue<'scope>,
        depth: usize,
        object: bool,
    ) -> Result<Value, Stop> {
        if depth == MAX_DEPTH {
            return Err(Stop::Depth);
        }
        let len = self.info(cx, value, true)?;
        self.charge_entries(len, object)?;
        if !self.path(cx, value, true)? {
            return Err(Stop::Cycle);
        }
        let result = self.entries(cx, value, depth + 1, len, object);
        // The authored path is call-local. A native failure may already have
        // poisoned reentry; only normal and recoverable exits may call pop.
        if !matches!(&result, Err(Stop::Native(_))) {
            cx.check_cancel()?;
            if !self.path(cx, value, false)? {
                return Err(NativeFault::Failed("could not pop JSON ancestor").into());
            }
        }
        result
    }

    fn charge_entries(&mut self, len: u64, object: bool) -> Result<(), Stop> {
        let count = usize::try_from(len).map_err(|_| Stop::Size)?;
        // The parent prepays one byte for each value (including this container).
        // Reserve the other delimiter, commas, and child bytes, plus two quotes
        // and a colon per object entry, before acquiring any key snapshot.
        let commas = count.saturating_sub(1);
        let entries = count.saturating_mul(if object { 4 } else { 1 });
        self.charge(1_usize.saturating_add(commas).saturating_add(entries))
    }

    fn entries<'scope>(
        &mut self,
        cx: &mut GenericCtx<'scope, '_>,
        value: &GenericValue<'scope>,
        depth: usize,
        len: u64,
        object: bool,
    ) -> Result<Value, Stop> {
        if object {
            let keys = cx.invoke_closure(&self.keys, &[value])?;
            let mut items = Map::new();
            for index in 0..len {
                cx.check_cancel()?;
                let (key, child) = cx.with_temp_scope(|entry| {
                    let index = entry.scalar(index)?;
                    let keys = entry.reborrow(&keys)?;
                    let key = entry.invoke_closure(&self.key_at, &[&keys, &index])?;
                    let text = match self.copy_text(entry, &key, 0) {
                        Ok(text) => text,
                        Err(error) => return Ok(Err(error)),
                    };
                    let value = entry.reborrow(value)?;
                    let child = entry.invoke_closure(&self.lookup, &[&value, &key])?;
                    Ok(self.value(entry, &child, depth).map(|child| (text, child)))
                })??;
                items.insert(key, child);
            }
            Ok(Value::Object(items))
        } else {
            let mut items = Vec::new();
            for index in 0..len {
                cx.check_cancel()?;
                let child = cx.with_temp_scope(|entry| {
                    let index = entry.scalar(index)?;
                    let value = entry.reborrow(value)?;
                    let child = entry.invoke_closure(&self.indexed, &[&value, &index])?;
                    Ok(self.value(entry, &child, depth))
                })??;
                items.push(child);
            }
            Ok(Value::Array(items))
        }
    }
}

fn encode(
    cx: &GenericCtx<'_, '_>,
    value: &Value,
    indent: Option<&[u8]>,
    limit: usize,
) -> Result<Vec<u8>, Stop> {
    let mut output = BoundedOutput {
        bytes: Vec::new(),
        limit,
        cancel: cx.cancel(),
        exceeded: false,
    };
    let result = if let Some(indent) = indent {
        let formatter = PrettyFormatter::with_indent(indent);
        value.serialize(&mut Serializer::with_formatter(&mut output, formatter))
    } else {
        value.serialize(&mut Serializer::new(&mut output))
    };
    cx.check_cancel()?;
    match result {
        Ok(()) => Ok(output.bytes),
        Err(_) if output.exceeded => Err(Stop::Size),
        Err(_) => Err(NativeFault::Failed("serde_json could not serialize a JSON value").into()),
    }
}

struct BoundedOutput<'a> {
    bytes: Vec<u8>,
    limit: usize,
    cancel: &'a CancellationToken,
    exceeded: bool,
}

impl Write for BoundedOutput<'_> {
    fn write(&mut self, chunk: &[u8]) -> IoResult<usize> {
        if EXECUTION_CANCELLATION && self.cancel.check().is_err() {
            return Err(IoError::other("JSON serialization cancelled"));
        }
        if chunk.len() > self.limit - self.bytes.len() {
            self.exceeded = true;
            return Err(IoError::other("JSON output exceeds the byte limit"));
        }
        let len = self.bytes.len() + chunk.len();
        let capacity = self.bytes.capacity();
        if len > capacity {
            let target = capacity.saturating_mul(2).max(len).min(self.limit);
            self.bytes
                .try_reserve_exact(target - self.bytes.len())
                .map_err(IoError::other)?;
        }
        self.bytes.extend_from_slice(chunk);
        Ok(chunk.len())
    }

    fn flush(&mut self) -> IoResult<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use kagari_base::cancellation::CancellationToken;

    use super::BoundedOutput;

    #[test]
    fn output_applies_execution_cancellation_policy_without_a_size_violation() {
        let cancel = CancellationToken::default();
        let mut output = BoundedOutput {
            bytes: Vec::new(),
            limit: 32,
            cancel: &cancel,
            exceeded: false,
        };
        output.write_all(b"[").unwrap();
        cancel.cancel();
        #[cfg(feature = "cancellation")]
        {
            assert!(output.write_all(b"null]").is_err());
            assert_eq!(output.bytes, b"[");
        }
        #[cfg(not(feature = "cancellation"))]
        {
            output.write_all(b"null]").unwrap();
            assert_eq!(output.bytes, b"[null]");
        }
        assert!(!output.exceeded);
    }
}
