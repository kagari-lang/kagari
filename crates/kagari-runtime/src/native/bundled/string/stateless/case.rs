//! Locale-independent casing with checked UTF-8 result sizes.

use std::str;

use crate::{
    native::{
        binding::{NativeFault, NativeFn, NativeRef, typed},
        bundled::{CompactBinding, ModuleOperation, string::text},
    },
    vm::{Fault, native::NativeCtx},
};

impl CompactBinding {
    pub(crate) fn string_case<const UPPER: bool, const ASCII: bool>() -> Self {
        typed::<Case<UPPER, ASCII>>().into_binding()
    }
}

struct Case<const UPPER: bool, const ASCII: bool>;

impl<const UPPER: bool, const ASCII: bool> NativeFn for Case<UPPER, ASCII> {
    type Args = (&'static str,);
    type Output = text::Output;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (source,): (NativeRef<'call, str>,),
    ) -> Result<Self::Output, NativeFault> {
        let input = cx.string(&source)?;
        let ascii = ASCII || input.is_ascii();
        let len = mapped_len::<UPPER>(input, ascii)?;
        cx.build_string(len, |cx, output| {
            let mut bytes = [0; char::MAX_LEN_UTF8];
            map_case::<UPPER>(cx.string(&source)?, ascii, |ch| {
                output.push(ch.encode_utf8(&mut bytes));
            });
            Ok(())
        })
    }
}

fn mapped_len<const UPPER: bool>(source: &str, ascii: bool) -> Result<usize, Fault> {
    if ascii {
        return Ok(source.len());
    }
    // Final and medial sigma have the same UTF-8 width. Sizing never has to
    // scan their context or retain a mapping table across the allocation poll.
    source.chars().try_fold(0usize, |len, ch| {
        let width = if UPPER {
            ch.to_uppercase().map(char::len_utf8).sum()
        } else {
            ch.to_lowercase().map(char::len_utf8).sum()
        };
        len.checked_add(width).ok_or(Fault::StringTooLong)
    })
}

fn map_case<const UPPER: bool>(source: &str, ascii: bool, mut emit: impl FnMut(char)) {
    for (at, ch) in source.char_indices() {
        if ascii {
            emit(if UPPER {
                ch.to_ascii_uppercase()
            } else {
                ch.to_ascii_lowercase()
            });
        } else if UPPER {
            ch.to_uppercase().for_each(&mut emit);
        } else if ch == 'Σ' && final_sigma(source, at) {
            emit('ς');
        } else {
            ch.to_lowercase().for_each(&mut emit);
        }
    }
}

fn final_sigma(text: &str, at: usize) -> bool {
    adjacent_cased(text[..at].chars().rev()) && !adjacent_cased(text[at + 'Σ'.len_utf8()..].chars())
}

fn adjacent_cased(chars: impl Iterator<Item = char>) -> bool {
    for ch in chars {
        if ch == 'Σ' || ch.is_ascii_alphabetic() {
            return true;
        }
        if ch.is_ascii_digit() || ch.is_ascii_whitespace() {
            return false;
        }
        // Rust exposes Cased and Case_Ignorable through string lowercase, not
        // scalar casing. Probe bounded context rather than duplicating its tables.
        if sigma_followed_by_cased(ch, b' ') {
            return true;
        }
        if !sigma_followed_by_cased(ch, b'A') {
            return false;
        }
    }
    false
}

fn sigma_followed_by_cased(ch: char, sentinel: u8) -> bool {
    let mut bytes = [0; 8];
    bytes[..3].copy_from_slice("AΣ".as_bytes());
    let end = 3 + ch.encode_utf8(&mut bytes[3..]).len();
    bytes[end] = sentinel;
    str::from_utf8(&bytes[..=end])
        .expect("probe is UTF-8")
        .to_lowercase()
        .starts_with("aσ")
}

#[cfg(test)]
mod tests {
    use super::{map_case, mapped_len};

    fn change_case<const UPPER: bool, const ASCII: bool>(source: &str) -> String {
        let mut result = String::new();
        map_case::<UPPER>(source, ASCII, |ch| result.push(ch));
        assert_eq!(mapped_len::<UPPER>(source, ASCII).unwrap(), result.len());
        result
    }

    #[test]
    fn unicode_casing_preserves_sigma_context_through_ignorable_marks() {
        let marks = "\u{0345}".repeat(4096);
        let text = format!("İßÉ ΑΣ{marks} ΑΣ{marks}Α ǅΣ 'Σ {marks}Σ");
        assert_eq!(change_case::<false, false>(&text), text.to_lowercase());
        assert_eq!(change_case::<true, false>(&text), text.to_uppercase());
        assert_eq!(change_case::<false, true>(&text), text.to_ascii_lowercase());
        assert_eq!(change_case::<true, true>(&text), text.to_ascii_uppercase());
    }
}
