//! Static formatting after the colon of an identifier hole.
use crate::ast::{
    tokens::{FormatText, Token},
    visit::{ElementRef, FieldContext, Walk},
};

/// The literal spelling stays in the token. The parsed options have no
/// additional source children, including on malformed input.
#[derive(Debug)]
pub struct Options {
    pub(crate) text: Token<FormatText>,
    pub(crate) parsed: Option<Spec>,
}

impl Walk for Options {
    fn walk<'a>(&'a self, context: FieldContext<'a>, output: &mut dyn FnMut(ElementRef<'a>)) {
        self.text.walk(context, output);
    }
}

/// For `{id:0>6X}` the fill is `0`, alignment `>`, width 6 and mode `X`.
/// A bare `0` flag instead pads after the numeric sign and prefix.
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    pub fill: char,
    pub align: Option<char>,
    pub plus: bool,
    pub prefix: bool,
    pub zero: bool,
    pub width: u32,
    pub precision: Option<u32>,
    pub mode: Option<char>,
}

impl Spec {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut rest = text;
        let mut chars = text.chars();
        let first = chars.next()?;
        let alignment = |ch: &char| matches!(*ch, '<' | '^' | '>');
        let (fill, align) = if let Some(align) = chars.next().filter(alignment) {
            if first.is_control() || matches!(first, '{' | '}' | '\\') {
                return None;
            }
            rest = chars.as_str();
            (first, Some(align))
        } else if alignment(&first) {
            rest = &rest[1..];
            (' ', Some(first))
        } else {
            (' ', None)
        };
        let plus = take(&mut rest, '+');
        let prefix = take(&mut rest, '#');
        let zero = take(&mut rest, '0');
        let width = if rest.starts_with(|ch: char| ch.is_ascii_digit()) {
            number(&mut rest)?
        } else {
            0
        };
        let precision = if take(&mut rest, '.') {
            Some(number(&mut rest)?)
        } else {
            None
        };
        if precision == Some(u32::MAX) {
            return None;
        }
        let mode = match rest {
            "" => None,
            "x" | "X" | "o" | "b" if precision.is_none() => rest.chars().next(),
            "e" | "E" => rest.chars().next(),
            _ => return None,
        };
        if (prefix && !matches!(mode, Some('b' | 'o' | 'x' | 'X')))
            || (zero && (align.is_some() || width == 0))
        {
            return None;
        }
        Some(Self {
            fill,
            align,
            plus,
            prefix,
            zero,
            width,
            precision,
            mode,
        })
    }
}

fn take(text: &mut &str, marker: char) -> bool {
    if let Some(tail) = text.strip_prefix(marker) {
        *text = tail;
        true
    } else {
        false
    }
}

fn number(text: &mut &str) -> Option<u32> {
    if !text.as_bytes().first()?.is_ascii_digit() {
        return None;
    }
    let mut value = 0u32;
    // Decimal u32 spelling. Bound scans even for a long run of zeroes.
    for _ in 0..10 {
        let Some(byte) = text.as_bytes().first().filter(|b| b.is_ascii_digit()) else {
            break;
        };
        value = value
            .checked_mul(10)?
            .checked_add(u32::from(*byte - b'0'))?;
        *text = &text[1..];
    }
    Some(value)
}
