//! Keep unsuffixed literals contextual until the selected frame is known.

use super::{Expr, Kind};

const RANGE: &str = "literal out of range";
const NUMBER: &str = "invalid numeric literal";
const ESCAPE: &str = "invalid literal escape";

#[derive(Debug, Clone)]
pub(super) enum Number {
    Integer { magnitude: u64, negative: bool },
    // Parse both precisions from the original digits to avoid double rounding.
    Float { narrow: f32, wide: f64 },
}

impl Number {
    pub(super) fn resolve(&self, expected: Option<Kind>) -> Result<(Kind, u64), String> {
        match *self {
            Self::Integer {
                magnitude,
                negative,
            } => {
                let kind = expected.unwrap_or(Kind::I32);
                let (min, max) = kind.integer_bounds().ok_or("expected integer operands")?;
                let value = i128::from(magnitude);
                let value = if negative { -value } else { value };
                if (negative && min == 0) || !(min..=max).contains(&value) {
                    return Err(RANGE.into());
                }
                Ok((kind, value as u64))
            }
            Self::Float { narrow, wide } => match expected.unwrap_or(Kind::F64) {
                Kind::F32 if narrow.is_finite() => Ok((Kind::F32, u64::from(narrow.to_bits()))),
                Kind::F64 if wide.is_finite() => Ok((Kind::F64, wide.to_bits())),
                Kind::F32 | Kind::F64 => Err(RANGE.into()),
                _ => Err("expected floating-point operands".into()),
            },
        }
    }
}

pub(super) fn number(input: &mut &str, negative: bool) -> Result<Expr, String> {
    let radix = match input.as_bytes() {
        [b'0', b'x', ..] => 16,
        [b'0', b'o', ..] => 8,
        [b'0', b'b', ..] => 2,
        _ => 10,
    };
    if radix != 10 {
        *input = &input[2..];
    }
    let start = *input;
    digits(input, radix)?;
    let mut float = false;
    if radix == 10 {
        if matches!(input.as_bytes(), [b'.', b'0'..=b'9', ..]) {
            float = true;
            *input = &input[1..];
            digits(input, 10)?;
        }
        if input.starts_with(['e', 'E']) {
            float = true;
            *input = &input[1..];
            if input.starts_with(['+', '-']) {
                *input = &input[1..];
            }
            digits(input, 10)?;
        }
    }
    let text = start[..start.len() - input.len()].replace('_', "");
    let rest = *input;
    let suffix = rest.strip_prefix('_').unwrap_or(rest);
    let end = suffix
        .find(|ch: char| !ch.is_ascii_alphanumeric())
        .unwrap_or(suffix.len());
    let kind = match &suffix[..end] {
        "" if !input.starts_with('_') => None,
        "i8" => Some(Kind::I8),
        "i16" => Some(Kind::I16),
        "i32" => Some(Kind::I32),
        "i64" => Some(Kind::I64),
        "u8" => Some(Kind::U8),
        "u16" => Some(Kind::U16),
        "u32" => Some(Kind::U32),
        "u64" => Some(Kind::U64),
        "f32" if radix == 10 => Some(Kind::F32),
        "f64" if radix == 10 => Some(Kind::F64),
        _ => return Err(NUMBER.into()),
    };
    *input = &suffix[end..];
    let number = if float || matches!(kind, Some(Kind::F32 | Kind::F64)) {
        let narrow: f32 = text.parse().map_err(|_| NUMBER)?;
        let wide: f64 = text.parse().map_err(|_| NUMBER)?;
        if !wide.is_finite() {
            return Err(RANGE.into());
        }
        Number::Float {
            narrow: if negative { -narrow } else { narrow },
            wide: if negative { -wide } else { wide },
        }
    } else {
        let magnitude = u64::from_str_radix(&text, radix).map_err(|_| RANGE)?;
        if negative && magnitude > (1 << 63) {
            return Err(RANGE.into());
        }
        Number::Integer {
            magnitude,
            negative,
        }
    };
    if let Some(kind) = kind {
        let (_, bits) = number.resolve(Some(kind))?;
        Ok(Expr::Scalar(kind, bits))
    } else {
        Ok(Expr::Number(number))
    }
}

fn digits(input: &mut &str, radix: u32) -> Result<(), String> {
    let mut any = false;
    while let Some(ch) = input.chars().next() {
        if ch.is_digit(radix) {
            any = true;
        } else if ch != '_' || !any || !input[1..].starts_with(|c: char| c.is_digit(radix)) {
            break;
        }
        *input = &input[1..];
    }
    any.then_some(()).ok_or_else(|| NUMBER.into())
}

pub(super) fn quoted(input: &mut &str, quote: char) -> Result<Expr, String> {
    let mut text = String::new();
    while let Some(ch) = next(input) {
        match ch {
            c if c == quote => {
                if quote == '"' {
                    return Ok(Expr::Text(text));
                }
                let mut chars = text.chars();
                if let (Some(c), None) = (chars.next(), chars.next()) {
                    return Ok(Expr::Scalar(Kind::Char, u64::from(c)));
                }
                return Err("expected one character".into());
            }
            '\n' | '\r' | '\t' if quote == '\'' => return Err("invalid character literal".into()),
            '\r' if input.starts_with('\n') => continue,
            '\r' => return Err("unexpected carriage return".into()),
            '\\' if quote == '"' && (input.starts_with('\n') || input.starts_with("\r\n")) => {
                *input = input.trim_start_matches([' ', '\t', '\r', '\n']);
            }
            '\\' => text.push(escape(input)?),
            '{' | '}' if quote == '"' => {
                if next(input) != Some(ch) {
                    return Err("double literal braces in a string".into());
                }
                text.push(ch);
            }
            _ => text.push(ch),
        }
    }
    Err("unterminated literal".into())
}

fn next(input: &mut &str) -> Option<char> {
    let ch = input.chars().next()?;
    *input = &input[ch.len_utf8()..];
    Some(ch)
}

fn escape(input: &mut &str) -> Result<char, String> {
    Ok(match next(input).ok_or(ESCAPE)? {
        c @ ('\'' | '"' | '\\') => c,
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        '0' => '\0',
        'x' => {
            let hi = next(input).and_then(|ch| ch.to_digit(16)).ok_or(ESCAPE)?;
            let lo = next(input).and_then(|ch| ch.to_digit(16)).ok_or(ESCAPE)?;
            if hi > 7 {
                return Err(ESCAPE.into());
            }
            (hi * 16 + lo) as u8 as char
        }
        'u' if next(input) == Some('{') => {
            let mut value = 0;
            let mut count = 0;
            loop {
                match next(input).ok_or(ESCAPE)? {
                    '}' if count > 0 => break,
                    '_' if count > 0 => continue,
                    ch if count < 6 => {
                        value = value * 16 + ch.to_digit(16).ok_or(ESCAPE)?;
                        count += 1;
                    }
                    _ => return Err(ESCAPE.into()),
                }
            }
            char::from_u32(value).ok_or(ESCAPE)?
        }
        _ => return Err(ESCAPE.into()),
    })
}
