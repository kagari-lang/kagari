//! Format the admitted, acyclic transfer using Serde's map order and formatters.
use std::io::{Error as IoError, Result as IoResult, Write};

use kagari_runtime::compact::{NativeCtx, NativeFault, NativeFn, NativeRef};
use serde::Serialize;
use serde_json::{Map, Serializer, Value, ser::PrettyFormatter};

use super::{INVALID, header};

const INDENT: [u8; 16] = [b' '; 16];

pub(super) struct Format;

impl NativeFn for Format {
    type Args = (&'static str, u64, bool, u64);
    type Output = Option<String>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (tape, limit, pretty, width): (NativeRef<'call, str>, u64, bool, u64),
    ) -> Result<Self::Output, NativeFault> {
        let mut input = cx.string(&tape)?;
        let value = read(&mut input, 128)?;
        if !input.is_empty() {
            return Err(INVALID);
        }
        let indent = if pretty {
            let width = usize::try_from(width).map_err(|_| INVALID)?;
            Some(INDENT.get(..width).ok_or(INVALID)?)
        } else {
            None
        };
        encode(&value, indent, usize::try_from(limit).unwrap_or(usize::MAX))
    }
}

fn string(input: &mut &str, len: u64) -> Result<String, NativeFault> {
    let len = usize::try_from(len).map_err(|_| INVALID)?;
    let (text, rest) = input.split_at_checked(len).ok_or(INVALID)?;
    *input = rest;
    Ok(text.to_owned())
}

// Never reserve based on a tape count. Each child must consume a header and
// each container must fit the depth bound, even for an invalid Native call.
fn read(input: &mut &str, depth: u8) -> Result<Value, NativeFault> {
    let (tag, word) = header(input)?;
    Ok(match tag {
        'n' => Value::Null,
        't' | 'f' => Value::Bool(tag == 't'),
        'i' => Value::from(word as i64),
        'u' => Value::from(word),
        'd' => Value::from(f64::from_bits(word)),
        's' => Value::String(string(input, word)?),
        'a' if depth > 0 => {
            let mut items = Vec::new();
            for _ in 0..word {
                items.push(read(input, depth - 1)?);
            }
            Value::Array(items)
        }
        'o' if depth > 0 => {
            let mut items = Map::new();
            for _ in 0..word {
                let ('s', len) = header(input)? else {
                    return Err(INVALID);
                };
                let key = string(input, len)?;
                items.insert(key, read(input, depth - 1)?);
            }
            Value::Object(items)
        }
        _ => return Err(INVALID),
    })
}

fn encode(
    value: &Value,
    indent: Option<&[u8]>,
    limit: usize,
) -> Result<Option<String>, NativeFault> {
    let mut output = BoundedOutput {
        bytes: Vec::new(),
        limit,
        exceeded: false,
    };
    let result = if let Some(indent) = indent {
        let formatter = PrettyFormatter::with_indent(indent);
        value.serialize(&mut Serializer::with_formatter(&mut output, formatter))
    } else {
        value.serialize(&mut Serializer::new(&mut output))
    };
    match result {
        Ok(()) => String::from_utf8(output.bytes)
            .map(Some)
            .map_err(|_| NativeFault::Failed("serde_json emitted invalid UTF-8")),
        Err(_) if output.exceeded => Ok(None),
        Err(_) => Err(NativeFault::Failed(
            "serde_json could not serialize a JSON value",
        )),
    }
}

struct BoundedOutput {
    bytes: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl Write for BoundedOutput {
    fn write(&mut self, chunk: &[u8]) -> IoResult<usize> {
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
