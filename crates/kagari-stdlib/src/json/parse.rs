//! Project only the retained Serde tree, after duplicate-key resolution.
use std::{fmt::Write, io::Cursor};

use kagari_runtime::compact::{NativeCtx, NativeFault, NativeFn, NativeRef};
use serde_json::{Error, Value, from_reader};

pub(super) struct Parse;

impl NativeFn for Parse {
    type Args = (&'static str, u64);
    type Output = String;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (text, depth): (NativeRef<'call, str>, u64),
    ) -> Result<String, NativeFault> {
        parse(cx.string(&text)?, depth)
    }
}

fn parse(text: &str, depth: u64) -> Result<String, NativeFault> {
    // Preserve IoRead's line/column convention (notably at a consumed LF).
    let value = match from_reader::<_, Value>(Cursor::new(text.as_bytes())) {
        Ok(value) => value,
        Err(error) => return Ok(syntax(text, &error)),
    };
    let mut tape = String::new();
    if !emit(&mut tape, &value, depth)? {
        return Ok("D".into());
    }
    Ok(tape)
}

fn syntax(text: &str, error: &Error) -> String {
    let (line, column) = (error.line(), error.column());
    let offset = if line == 0 {
        0
    } else if error.is_eof() {
        text.len()
    } else {
        let start: usize = text
            .split_inclusive('\n')
            .take(line - 1)
            .map(str::len)
            .sum();
        start
            .saturating_add(column)
            .saturating_sub(1)
            .min(text.len())
    };
    format!("!{offset}:!{line}:!{column}:")
}

fn string(tape: &mut String, text: &str) {
    write!(tape, "s{}:", text.len()).unwrap();
    tape.push_str(text);
}

fn emit(tape: &mut String, value: &Value, depth: u64) -> Result<bool, NativeFault> {
    match value {
        Value::Null => tape.push('n'),
        Value::Bool(flag) => tape.push(if *flag { 't' } else { 'f' }),
        Value::Number(number) => {
            let (tag, bits) = if let Some(value) = number.as_i64() {
                ('i', value as u64)
            } else if let Some(value) = number.as_u64() {
                ('u', value)
            } else {
                (
                    'd',
                    number.as_f64().ok_or(NativeFault::InvalidScalar)?.to_bits(),
                )
            };
            write!(tape, "{tag}{bits}:").unwrap();
        }
        Value::String(text) => string(tape, text),
        Value::Array(_) | Value::Object(_) if depth == 0 => return Ok(false),
        Value::Array(items) => {
            write!(tape, "a{}:", items.len()).unwrap();
            for child in items {
                if !emit(tape, child, depth - 1)? {
                    return Ok(false);
                }
            }
        }
        Value::Object(items) => {
            write!(tape, "o{}:", items.len()).unwrap();
            for (key, child) in items {
                string(tape, key);
                if !emit(tape, child, depth - 1)? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}
