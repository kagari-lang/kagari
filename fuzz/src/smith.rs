//! Version 2 of the bounded typed source recipes + type-directed random program generator.

mod typed;

use arbitrary::Unstructured;

pub const VERSION: u32 = 2;
pub const VARIANTS: u8 = 10;
pub const MAX_INPUT_BYTES: usize = 256;

#[derive(Debug, PartialEq)]
pub enum Expected {
    I32(i32),
    I64(i64),
    U64(u64),
    F64(f64),
    Bool(bool),
    Char(char),
    Overflow,
    /// VM is the reference oracle; stripped KBC VM, optimized JIT, unoptimized JIT,
    /// and GC stress runs must match the VM outcome, trap, and committed `TRACE`.
    Differential,
}

pub struct Case {
    pub name: &'static str,
    pub source: String,
    pub expected: Expected,
    pub trace: Option<&'static [i64]>,
    pub read_trace: bool,
    pub managed: bool,
    pub collections: bool,
}

pub fn from_bytes(data: &[u8]) -> Option<Case> {
    if data.is_empty() || data.len() > MAX_INPUT_BYTES {
        return None;
    }
    // Preserve exact v1 independent-expected controls for compact 4-byte control seeds;
    // route `shape >= 9` or longer entropy inputs to the type-directed v2 generator.
    if data.len() > 4 || data[0] >= 9 {
        return Some(typed::generate(&data[1..]));
    }
    let mut input = Unstructured::new(data);
    let shape = input.int_in_range(0..=8).ok()?;
    let a = input.int_in_range(1..=40).ok()?;
    let b = input.int_in_range(1..=24).ok()?;
    let flag = input.arbitrary::<bool>().ok()?;
    Some(match shape {
        0 => scalar(
            "i32-branch",
            "i32",
            format!("if {flag} {{ {a} + {b} }} else {{ {a} - {b} }}"),
            Expected::I32(if flag { a + b } else { a - b }),
        ),
        1 => scalar(
            "i64",
            "i64",
            format!("{a}i64 * {b}i64"),
            Expected::I64(i64::from(a * b)),
        ),
        2 => scalar(
            "u64",
            "u64",
            format!("{a}u64 + {b}u64"),
            Expected::U64((a + b) as u64),
        ),
        3 => scalar(
            "f64",
            "f64",
            format!("{a}.0f64 / 2.0f64 + {b}.0f64"),
            Expected::F64(f64::from(a) / 2.0 + f64::from(b)),
        ),
        4 => scalar(
            "bool",
            "bool",
            format!("{flag} && {}", a > b),
            Expected::Bool(flag && a > b),
        ),
        5 => {
            let ch = if flag { 'λ' } else { 'x' };
            scalar("char", "char", format!("'{ch}'"), Expected::Char(ch))
        }
        6 => {
            let n = a % 9;
            Case {
                name: "loop-recursion",
                source: format!(
                    "
use core::cmp::PartialOrd;
fn repeat(n: i32, v: i32) -> i32 {{
    if n == 0 {{ v }} else {{ repeat(n - 1, v) + 1 }}
}}
fn count(n: i32) -> i32 {{
    var i = 0;
    var sum = 0;
    while i < n {{
        i += 1;
        if i % 2 == 0 {{ continue; }}
        sum += i;
    }};
    sum
}}
fn main() -> i32 {{ repeat({n}, {b}) + count({n}) }}
"
                ),
                expected: Expected::I32(b + n + (1..=n).filter(|i| i % 2 != 0).sum::<i32>()),
                trace: None,
                read_trace: false,
                managed: false,
                collections: false,
            }
        }
        7 => effects(a, b, flag),
        _ => managed(a, b, flag),
    })
}

fn scalar(name: &'static str, ty: &str, expression: String, expected: Expected) -> Case {
    Case {
        name,
        source: format!("fn main() -> {ty} {{ {expression} }}\n"),
        expected,
        trace: None,
        read_trace: false,
        managed: false,
        collections: false,
    }
}

fn effects(a: i32, b: i32, overflow: bool) -> Case {
    let input = if overflow { i32::MAX } else { a };
    Case {
        name: "ordered-checked-effects",
        source: format!(
            "
static var TRACE: i64 = 0i64;
pub fn trace() -> i64 {{ TRACE }}
fn record(tag: i64, value: i32) -> i32 {{
    TRACE = TRACE * 257i64 + tag;
    value
}}
fn main() -> i32 {{
    record(1i64, {input}) + record(2i64, {b}) + record(3i64, 1)
}}
"
        ),
        expected: if overflow {
            Expected::Overflow
        } else {
            Expected::I32(a + b + 1)
        },
        trace: Some(if overflow { &[1, 2] } else { &[1, 2, 3] }),
        read_trace: true,
        managed: false,
        collections: false,
    }
}

fn managed(a: i32, b: i32, valid: bool) -> Case {
    Case {
        name: "managed-propagation",
        source: format!(
            "
use alloc::buffer::Buffer;
use core::option::{{None, Option, Some}};
use core::result::{{Err, Ok, Result}};
struct Cell {{ var value: i32 }}
enum Payload {{ Item(Cell), Empty }}
fn optional(yes: bool, value: i32) -> Option<i32> {{
    val item = if yes {{ Some(value) }} else {{ None }};
    Some(item?)
}}
fn checked(yes: bool, value: i32) -> Result<i32, i32> {{
    val item = if yes {{ Ok(value) }} else {{ Err({b}) }};
    Ok(item?)
}}
fn work(yes: bool) -> i32 {{
    val cell = Cell {{ value: {a} }};
    val alias = cell;
    val payload = if yes {{ Payload::Item(alias) }} else {{ Payload::Empty }};
    val list = [{a}, {b}];
    val buffer: Buffer<i32> = Buffer::new(1u64);
    buffer.write(0u64, list[1u64]);
    match payload {{
        Payload::Item(item) => {{ item.value = buffer.read(0u64); }},
        Payload::Empty => (),
    }};
    val output = match optional(yes, cell.value) {{ Some(v) => v, None => cell.value }};
    match checked(yes, output) {{ Ok(v) => v + cell.value, Err(e) => e + cell.value }}
}}
fn main() -> i32 {{ work({valid}) }}
"
        ),
        expected: Expected::I32(if valid { 2 * b } else { a + b }),
        trace: None,
        read_trace: false,
        managed: true,
        collections: false,
    }
}
