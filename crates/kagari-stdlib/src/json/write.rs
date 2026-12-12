//! Bounded serialization through scoped access to the original Kagari DOM.

use std::{
    io::{Error as IoError, Result as IoResult, Write},
    str,
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::compact::{GenericCtx, GenericOutput, GenericValue, NativeFault};
use serde::Serialize;
use serde_json::{Map, Number, Serializer, Value, ser::PrettyFormatter};

use crate::collections::{hash::table::Table, vec::VecRef};

use super::{Dom, Outcome, WriteArgs, error, finish};

const MAX_DEPTH: usize = 128;
const INDENT: [u8; 16] = [b' '; 16];

pub(super) fn stringify<'a>(
    cx: &mut GenericCtx<'a, '_>,
    output_limit: u64,
    pretty: bool,
) -> Result<GenericOutput<'a>, NativeFault> {
    let indent = if pretty {
        let arg = cx.arg(1)?;
        let width = cx.read_scalar::<u64>(&arg)?;
        if width > INDENT.len() as u64 {
            return failure(cx, "InvalidIndent");
        }
        Some(&INDENT[..width as usize])
    } else {
        None
    };
    let limit = usize::try_from(output_limit).unwrap_or(usize::MAX);
    if limit == 0 {
        return failure(cx, "SizeLimit");
    }
    let value = cx.with_temp_scope(|stage| {
        let root = stage.arg(0)?;
        let mut staging = Staging {
            remaining: limit - 1,
        };
        Ok(staging.value(stage, &root, 0, &|_, _| Ok(false)))
    })?;
    match value.and_then(|value| encode(cx, &value, indent, limit)) {
        Ok(bytes) => {
            let text = str::from_utf8(&bytes)
                .map_err(|_| NativeFault::Failed("serde_json emitted invalid UTF-8"))?;
            let text = cx.with_string_builder(|builder| builder.append_text(text))?;
            finish(cx, cx.enum_variant::<Outcome, WriteArgs>("Ok")?, text)
        }
        Err(Stop::Size) => failure(cx, "SizeLimit"),
        Err(Stop::Depth) => failure(cx, "DepthLimit"),
        Err(Stop::Cycle) => failure(cx, "Cycle"),
        Err(Stop::Native(error)) => Err(error),
    }
}

fn failure<'a>(cx: &mut GenericCtx<'a, '_>, kind: &str) -> Result<GenericOutput<'a>, NativeFault> {
    let payload = error(cx, kind, None)?;
    finish(cx, cx.enum_variant::<Outcome, WriteArgs>("Err")?, payload)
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

// Each predicate borrows an ancestor's rooted backing collection. It cannot
// escape the visit or keep siblings alive after the child scope retires.
type Ancestors<'a> =
    dyn Fn(&GenericCtx<'_, '_>, &GenericValue<'_>) -> Result<bool, NativeFault> + 'a;

struct Staging {
    remaining: usize,
}

impl Staging {
    fn charge(&mut self, bytes: usize) -> Result<(), Stop> {
        self.remaining = self.remaining.checked_sub(bytes).ok_or(Stop::Size)?;
        Ok(())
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

    fn value(
        &mut self,
        cx: &mut GenericCtx<'_, '_>,
        value: &GenericValue<'_>,
        depth: usize,
        ancestors: &Ancestors<'_>,
    ) -> Result<Value, Stop> {
        cx.check_cancel()?;
        let case = cx.enum_case::<Dom, ()>(value)?;
        match case.name() {
            "Null" => {
                self.charge(3)?;
                Ok(Value::Null)
            }
            "Bool" => {
                let field = cx.enum_field(value, &case, 0)?;
                let flag = cx.read_scalar::<bool>(&field)?;
                self.charge(if flag { 3 } else { 4 })?;
                Ok(Value::Bool(flag))
            }
            "Int" => {
                let field = cx.enum_field(value, &case, 0)?;
                Ok(Value::from(cx.read_scalar::<i64>(&field)?))
            }
            "Uint" => {
                let field = cx.enum_field(value, &case, 0)?;
                Ok(Value::from(cx.read_scalar::<u64>(&field)?))
            }
            "Float" => {
                let field = cx.enum_field(value, &case, 0)?;
                if let Some(number) = Number::from_f64(cx.read_scalar::<f64>(&field)?) {
                    return Ok(Value::Number(number));
                }
                self.charge(3)?;
                Ok(Value::Null)
            }
            "String" => {
                let field = cx.enum_field(value, &case, 0)?;
                Ok(Value::String(self.copy_text(cx, &field, 1)?))
            }
            "Array" | "Object" => {
                if depth == MAX_DEPTH {
                    return Err(Stop::Depth);
                }
                let parent = cx.enum_field(value, &case, 0)?;
                self.container(cx, parent, depth, ancestors, case.name() == "Object")
            }
            _ => Err(NativeFault::Failed("Unknown JsonValue variant").into()),
        }
    }

    fn container<'a>(
        &mut self,
        cx: &mut GenericCtx<'a, '_>,
        parent: GenericValue<'a>,
        depth: usize,
        ancestors: &Ancestors<'_>,
        object: bool,
    ) -> Result<Value, Stop> {
        let path = |cx: &GenericCtx<'_, '_>, candidate: &GenericValue<'_>| {
            Ok(cx.same_reference(candidate, &parent)? || ancestors(cx, candidate)?)
        };
        if object {
            let map = Table::map(cx, parent.clone())?;
            let count = map.len(cx)?;
            self.admit_container(cx, ancestors, &parent, count, true)?;
            let mut items = Map::new();
            for index in 0..count {
                cx.check_cancel()?;
                let (key, child) = cx.with_temp_scope(|entry| {
                    let (key, child) = map.entry(entry, index)?;
                    Ok(self.copy_text(entry, &key, 0).and_then(|text| {
                        self.value(entry, &child, depth + 1, &path)
                            .map(|value| (text, value))
                    }))
                })??;
                items.insert(key, child);
            }
            Ok(Value::Object(items))
        } else {
            let array = VecRef::new(cx, parent.clone())?;
            let count = array.len(cx)?;
            self.admit_container(cx, ancestors, &parent, count, false)?;
            let mut items = Vec::new();
            for index in 0..count {
                cx.check_cancel()?;
                items.push(cx.with_temp_scope(|entry| {
                    let child = array.at(entry, index)?;
                    Ok(self.value(entry, &child, depth + 1, &path))
                })??);
            }
            Ok(Value::Array(items))
        }
    }

    fn admit_container(
        &mut self,
        cx: &GenericCtx<'_, '_>,
        ancestors: &Ancestors<'_>,
        parent: &GenericValue<'_>,
        count: usize,
        object: bool,
    ) -> Result<(), Stop> {
        // One byte per child, the closing delimiter, separators, and the
        // opening and closing quotes and colon for every object key.
        let commas = count.saturating_sub(1);
        let entries = count.saturating_mul(if object { 4 } else { 1 });
        self.charge(1_usize.saturating_add(commas).saturating_add(entries))?;
        if ancestors(cx, parent)? {
            return Err(Stop::Cycle);
        }
        Ok(())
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
