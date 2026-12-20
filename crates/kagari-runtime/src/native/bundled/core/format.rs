//! Numeric conversion and Unicode scalar padding for static interpolation.
//! Width-dependent storage goes directly into the GC-admitted output.
use crate::{
    heap::storage::{NativeString, StringBuilder},
    native::{
        binding::{NativeFault, NativeFn, NativeRef, typed},
        bundled::NativeModule,
    },
    vm::{Fault, native::NativeCtx},
};
use std::marker::PhantomData;

pub(super) fn register(module: &mut NativeModule) {
    module.function("pad", typed::<Pad>());
    module.function("signed", typed::<Signed>());
    module.function("radix", typed::<Radix>());
    module.method("impl Real for f32", "render", typed::<Real<f32>>());
    module.method("impl Real for f64", "render", typed::<Real<f64>>());
}

const INVALID: NativeFault = NativeFault::Failed("invalid formatting options");

struct Padding {
    width: usize,
    fill: char,
    align: char,
}

impl Padding {
    fn new(width: u32, fill: u32, align: u32) -> Result<Self, NativeFault> {
        Ok(Self {
            width: width as usize,
            fill: char::from_u32(fill).ok_or(INVALID)?,
            align: char::from_u32(align).ok_or(INVALID)?,
        })
    }

    fn render(
        &self,
        cx: &mut NativeCtx<'_, '_>,
        head: &str,
        body: &str,
        zeros: usize,
        exponent: &str,
    ) -> Result<NativeString, NativeFault> {
        let total = head
            .len()
            .checked_add(body.len())
            .and_then(|n| n.checked_add(zeros))
            .and_then(|n| n.checked_add(exponent.len()))
            .ok_or(Fault::StringTooLong)?;
        let spare = self.width.saturating_sub(total);
        self.write(cx, total, spare, |cx, out| {
            out.push(head);
            if self.align == '0' {
                repeat(cx, out, '0', spare)?;
            }
            out.push(body);
            repeat(cx, out, '0', zeros)?;
            out.push(exponent);
            Ok(())
        })
    }

    fn text<'call>(
        &self,
        cx: &mut NativeCtx<'call, '_>,
        input: NativeRef<'call, str>,
        plus: Option<u32>,
    ) -> Result<NativeString, NativeFault> {
        let text = cx.string(&input)?;
        let negative = plus.is_some() && text.starts_with('-');
        let positive = plus == Some(1) && !negative && text != "NaN";
        let total = text
            .len()
            .checked_add(usize::from(positive))
            .ok_or(Fault::StringTooLong)?;
        let mut spare = self.width.saturating_sub(usize::from(positive));
        for (index, _) in text.chars().take(spare).enumerate() {
            if index.is_multiple_of(4096) {
                cx.check_cancel()?;
            }
            spare -= 1;
        }
        self.write(cx, total, spare, |cx, out| {
            let text = cx.string(&input)?;
            if positive {
                out.push("+");
            }
            if negative {
                out.push("-");
            }
            if self.align == '0' {
                repeat(cx, out, '0', spare)?;
            }
            out.push(&text[usize::from(negative)..]);
            Ok(())
        })
    }

    fn write<'call, 'vm>(
        &self,
        cx: &mut NativeCtx<'call, 'vm>,
        total: usize,
        spare: usize,
        emit: impl FnOnce(&NativeCtx<'call, 'vm>, &mut StringBuilder) -> Result<(), NativeFault>,
    ) -> Result<NativeString, NativeFault> {
        let (left, right) = match self.align {
            '<' => (0, spare),
            '>' => (spare, 0),
            '^' => (spare / 2, spare - spare / 2),
            '0' => (0, 0),
            _ => return Err(INVALID),
        };
        let unit = if self.align == '0' {
            1
        } else {
            self.fill.len_utf8()
        };
        let len = spare
            .checked_mul(unit)
            .and_then(|n| total.checked_add(n))
            .ok_or(Fault::StringTooLong)?;
        cx.build_string(len, |cx, out| {
            repeat(cx, out, self.fill, left)?;
            emit(cx, out)?;
            repeat(cx, out, self.fill, right)
        })
    }
}

fn repeat(
    cx: &NativeCtx<'_, '_>,
    out: &mut StringBuilder,
    fill: char,
    count: usize,
) -> Result<(), NativeFault> {
    let mut bytes = [0; 4];
    let text = fill.encode_utf8(&mut bytes);
    for n in 0..count {
        if n.is_multiple_of(4096) {
            cx.check_cancel()?;
        }
        out.push(text);
    }
    Ok(())
}

struct Pad;

impl NativeFn for Pad {
    type Args = (&'static str, u32, u32, u32);
    type Output = NativeString;

    fn call<'c>(
        cx: &mut NativeCtx<'c, '_>,
        (text, w, f, a): (NativeRef<'c, str>, u32, u32, u32),
    ) -> Result<NativeString, NativeFault> {
        Padding::new(w, f, a)?.text(cx, text, None)
    }
}

struct Signed;

impl NativeFn for Signed {
    type Args = (&'static str, u32, u32, u32, u32);
    type Output = NativeString;

    fn call<'c>(
        cx: &mut NativeCtx<'c, '_>,
        (text, w, f, a, plus): (NativeRef<'c, str>, u32, u32, u32, u32),
    ) -> Result<NativeString, NativeFault> {
        Padding::new(w, f, a)?.text(cx, text, Some(plus))
    }
}

struct Radix;

impl NativeFn for Radix {
    type Args = (u64, u32, u32, u32, u32, u32, u32);
    type Output = NativeString;

    fn call(
        cx: &mut NativeCtx<'_, '_>,
        (n, w, f, a, plus, mode, prefix): Self::Args,
    ) -> Result<NativeString, NativeFault> {
        let (base, digits) = match char::from_u32(mode) {
            Some('X') => ("0x", format!("{n:X}")),
            Some('x') => ("0x", format!("{n:x}")),
            Some('b') => ("0b", format!("{n:b}")),
            Some('o') => ("0o", format!("{n:o}")),
            _ => return Err(INVALID),
        };
        let mut head = String::new();
        if plus == 1 {
            head.push('+');
        }
        if prefix == 1 {
            head.push_str(base);
        }
        Padding::new(w, f, a)?.render(cx, &head, &digits, 0, "")
    }
}

struct Real<T>(PhantomData<T>);

macro_rules! real {
    ($ty:ty) => {
        impl NativeFn for Real<$ty> {
            type Args = ($ty, u32, u32, u32, u32, u32, u32);
            type Output = NativeString;

            fn call(
                cx: &mut NativeCtx<'_, '_>,
                (n, w, f, a, plus, mode, precision): Self::Args,
            ) -> Result<NativeString, NativeFault> {
                // Every finite binary64 fraction terminates by digit 1074.
                // Stream any further decimal zeros after admission.
                let digits = precision.min(1074) as usize;
                let extra = if precision == u32::MAX || !n.is_finite() {
                    0
                } else {
                    precision as usize - digits
                };
                let formatted = match (char::from_u32(mode), precision == u32::MAX) {
                    (Some('e'), true) => format!("{n:e}"),
                    (Some('E'), true) => format!("{n:E}"),
                    (Some('e'), false) => format!("{n:.digits$e}"),
                    (Some('E'), false) => format!("{n:.digits$E}"),
                    (Some('f'), false) => format!("{n:.digits$}"),
                    _ => return Err(INVALID),
                };
                let (sign, text) = if let Some(body) = formatted.strip_prefix('-') {
                    ("-", body)
                } else if plus == 1 && !n.is_nan() {
                    ("+", formatted.as_str())
                } else {
                    ("", formatted.as_str())
                };
                let (body, exponent) = text.split_at(text.find(['e', 'E']).unwrap_or(text.len()));
                Padding::new(w, f, a)?.render(cx, sign, body, extra, exponent)
            }
        }
    };
}

real!(f32);
real!(f64);
