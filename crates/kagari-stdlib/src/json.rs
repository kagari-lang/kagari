//! Closed Serde leaves. Only managed text and scalars cross the boundary;
//! Script owns the DOM, its collection identities and the active write path.
mod parse;
mod write;

use kagari_runtime::{
    compact::{Converted, ManagedOutput, NativeCtx, NativeFault, NativeFn, NativeRef, typed},
    native::bundled::NativeModule,
};

use crate::portable::JsonLimits;

pub(crate) fn register(m: &mut NativeModule, limits: JsonLimits) {
    m.function("input_limit", move || {
        limits.max_input_bytes.unwrap_or(u64::MAX)
    });
    m.function("output_limit", move || {
        limits.max_output_bytes.unwrap_or(u64::MAX)
    });
    m.function("parse_tape", typed::<parse::Parse>());
    m.function("read_header", typed::<ReadHeader>());
    m.function("format_tape", typed::<write::Format>());
}

// Private preorder tape shared with std/json.kgr. n/t/f and D (depth failure)
// stand alone. Other tags carry a decimal u64 followed by ':': scalar bits,
// container arity, raw UTF-8 byte length, or one of three syntax coordinates.
// A String carrier keeps the entire transfer rooted and charged to the actor;
// no handle table, Rust tree or loan survives a call.
const INVALID: NativeFault = NativeFault::Failed("invalid JSON transfer tape");

fn header(input: &mut &str) -> Result<(char, u64), NativeFault> {
    let tag = input.as_bytes().first().copied().ok_or(INVALID)?;
    *input = input.get(1..).ok_or(INVALID)?;
    let word = match tag {
        b'n' | b't' | b'f' | b'D' => 0,
        b'i' | b'u' | b'd' | b'a' | b'o' | b's' | b'!' => {
            let (digits, rest) = input.split_once(':').ok_or(INVALID)?;
            *input = rest;
            digits.parse().map_err(|_| INVALID)?
        }
        _ => return Err(INVALID),
    };
    Ok((char::from(tag), word))
}

struct ReadHeader;

impl NativeFn for ReadHeader {
    type Args = (&'static str, u64);
    type Output = ManagedOutput<Converted<(char, u64, u64)>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (tape, offset): (NativeRef<'call, str>, u64),
    ) -> Result<Self::Output, NativeFault> {
        let tape = cx.string(&tape)?;
        let offset = usize::try_from(offset).map_err(|_| INVALID)?;
        let mut rest = tape.get(offset..).ok_or(INVALID)?;
        let (tag, word) = header(&mut rest)?;
        let next = (tape.len() - rest.len()) as u64;
        cx.encode_value((tag, word, next))
    }
}
