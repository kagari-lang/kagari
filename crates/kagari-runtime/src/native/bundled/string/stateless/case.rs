//! Default Unicode and ASCII casing with bounded staging across scratch growth.

use std::str;

use crate::{
    native::{
        binding::NativeFault,
        bundled::{
            CompactBinding,
            string::{
                poller,
                text::{WORK_BYTES, WorkBudget},
            },
        },
        generic::{GenericNativeFn, GenericParam, GenericResult},
    },
    vm::{
        Fault,
        native::generic::{GenericCtx, GenericOutput},
    },
};

use super::{STRING, build};

impl CompactBinding {
    pub(crate) fn string_case<const UPPER: bool, const ASCII: bool>() -> Self {
        Self::generic::<ChangeCase<UPPER, ASCII>>()
    }
}

struct ChangeCase<const UPPER: bool, const ASCII: bool>;

impl<const UPPER: bool, const ASCII: bool> GenericNativeFn for ChangeCase<UPPER, ASCII> {
    const PARAMETERS: &'static [GenericParam] = &[STRING];
    const RESULT: GenericResult = GenericResult::Value(STRING);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let source = cx.arg(0)?;
        let result = build(cx, |cx| {
            let mut offset = 0;
            let mut bytes = [0; WORK_BYTES];
            loop {
                cx.check_cancel()?;
                let (end, len) = cx.with_string(&source, |text| {
                    case_chunk::<UPPER, ASCII>(
                        text,
                        offset,
                        &mut bytes,
                        &mut WorkBudget::new(&mut poller(cx.cancel())),
                    )
                })??;
                if offset == end {
                    return Ok(());
                }
                cx.append_text(str::from_utf8(&bytes[..len]).expect("case mapping writes UTF-8"))?;
                offset = end;
            }
        })?;
        Ok(GenericOutput::Value(result))
    }
}

fn case_chunk<const UPPER: bool, const ASCII: bool>(
    text: &str,
    start: usize,
    buffer: &mut [u8; WORK_BYTES],
    budget: &mut WorkBudget<'_>,
) -> Result<(usize, usize), Fault> {
    if ASCII {
        let end = text.floor_char_boundary(start.saturating_add(WORK_BYTES));
        let bytes = &mut buffer[..end - start];
        bytes.copy_from_slice(&text.as_bytes()[start..end]);
        if UPPER {
            bytes.make_ascii_uppercase();
        } else {
            bytes.make_ascii_lowercase();
        }
        return Ok((end, bytes.len()));
    }

    let mut end = start;
    let mut len = 0;
    for ch in text[start..].chars() {
        // Rust's full scalar mapping may expand to three scalars.
        if buffer.len() - len < 3 * char::MAX_LEN_UTF8 {
            break;
        }
        if UPPER {
            len += encode_mapping(ch.to_uppercase(), &mut buffer[len..]);
        } else if ch == 'Σ' && final_sigma(text, end, budget)? {
            len += 'ς'.encode_utf8(&mut buffer[len..]).len();
        } else {
            len += encode_mapping(ch.to_lowercase(), &mut buffer[len..]);
        }
        end += ch.len_utf8();
    }
    Ok((end, len))
}

fn encode_mapping(iter: impl Iterator<Item = char>, buffer: &mut [u8]) -> usize {
    let mut len = 0;
    for ch in iter {
        len += ch.encode_utf8(&mut buffer[len..]).len();
    }
    len
}

fn final_sigma(text: &str, at: usize, budget: &mut WorkBudget<'_>) -> Result<bool, Fault> {
    let before = adjacent_cased(text[..at].chars().rev(), budget)?;
    Ok(before && !adjacent_cased(text[at + 'Σ'.len_utf8()..].chars(), budget)?)
}

fn adjacent_cased(
    chars: impl Iterator<Item = char>,
    budget: &mut WorkBudget<'_>,
) -> Result<bool, Fault> {
    for ch in chars {
        budget.step()?;
        if ch == 'Σ' || ch.is_ascii_alphabetic() {
            return Ok(true);
        }
        if ch.is_ascii_digit() || ch.is_ascii_whitespace() {
            return Ok(false);
        }
        // Rust's default string lowercase exposes the Cased and Case_Ignorable
        // tables through final-sigma context, while char casing alone does not.
        // Probe a bounded input instead of embedding another Unicode version.
        // Each scan stops at the next sigma, so intervening text is visited at
        // most once from each side (including a long run of combining marks).
        if sigma_followed_by_cased(ch, b' ') {
            return Ok(true);
        }
        if !sigma_followed_by_cased(ch, b'A') {
            return Ok(false);
        }
    }
    Ok(false)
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
    use super::{WORK_BYTES, WorkBudget, case_chunk};
    use std::str;

    use crate::vm::Fault;

    #[test]
    fn unicode_casing_matches_whole_string_across_chunks() {
        let marks = "\u{0345}".repeat(WORK_BYTES);
        let text = format!("İßÉ ΑΣ{marks} ΑΣ{marks}Α ǅΣ 'Σ {marks}Σ");
        assert_eq!(case::<false, false>(&text), text.to_lowercase());
        assert_eq!(case::<true, false>(&text), text.to_uppercase());
        assert_eq!(case::<false, true>(&text), text.to_ascii_lowercase());
        assert_eq!(case::<true, true>(&text), text.to_ascii_uppercase());
    }

    #[test]
    fn long_sigma_context_checks_cancellation_before_mapping() {
        let text = "AΣ".to_owned() + &"\u{0345}".repeat(WORK_BYTES * 2);
        let mut polls = 0;
        let mut poll = || {
            polls += 1;
            if polls == 2 {
                Err(Fault::Cancelled)
            } else {
                Ok(())
            }
        };
        assert!(matches!(
            case_chunk::<false, false>(
                &text,
                0,
                &mut [0; WORK_BYTES],
                &mut WorkBudget::new(&mut poll)
            ),
            Err(Fault::Cancelled)
        ));
    }

    fn case<const UPPER: bool, const ASCII: bool>(text: &str) -> String {
        let mut out = String::new();
        let mut bytes = [0; WORK_BYTES];
        let mut start = 0;
        let mut poll = || Ok(());
        let mut budget = WorkBudget::new(&mut poll);
        while start < text.len() {
            let (end, len) =
                case_chunk::<UPPER, ASCII>(text, start, &mut bytes, &mut budget).unwrap();
            out.push_str(str::from_utf8(&bytes[..len]).unwrap());
            start = end;
        }
        out
    }
}
