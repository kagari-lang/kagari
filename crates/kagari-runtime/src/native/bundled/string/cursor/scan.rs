//! Preview one item without editing the heap-backed cursor position.

use std::ops::Range;

use crate::{
    native::{binding::NativeFault, bundled::string::stateless::search},
    vm::native::generic::{GenericCtx, GenericValue, cursor::CursorPosition},
};

const WORK_BYTES: usize = 4096;

type Poll<'a> = &'a mut dyn FnMut() -> Result<(), NativeFault>;
type Pull = (Option<Preview>, CursorPosition);

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Chars,
    CharIndices,
    Bytes,
    Lines,
    Split,
    SplitWhitespace,
}

pub(super) enum Preview {
    Char(char),
    CharIndex(usize, char),
    Byte(u8),
    Text(Range<usize>),
}

pub(super) fn pull(
    kind: Kind,
    text: &str,
    position: CursorPosition,
    poll: Poll<'_>,
) -> Result<Pull, NativeFault> {
    let start = match position {
        CursorPosition::Start => 0,
        CursorPosition::At(offset) => offset,
        CursorPosition::Done => return Ok((None, CursorPosition::Done)),
    };
    if matches!(kind, Kind::Bytes) {
        return Ok(match text.as_bytes().get(start).copied() {
            Some(byte) => (Some(Preview::Byte(byte)), CursorPosition::At(start + 1)),
            None => (None, CursorPosition::Done),
        });
    }
    let tail = text
        .get(start..)
        .ok_or(NativeFault::Failed("invalid String cursor offset"))?;
    if tail.is_empty() {
        return Ok((None, CursorPosition::Done));
    }
    match kind {
        Kind::Chars | Kind::CharIndices => {
            let ch = tail.chars().next().expect("nonempty UTF-8 tail");
            let item = if matches!(kind, Kind::Chars) {
                Preview::Char(ch)
            } else {
                Preview::CharIndex(start, ch)
            };
            Ok((Some(item), CursorPosition::At(start + ch.len_utf8())))
        }
        Kind::Lines => lines(tail, start, poll),
        Kind::SplitWhitespace => whitespace(tail, start, poll),
        Kind::Bytes | Kind::Split => unreachable!("separate byte and substring paths"),
    }
}

pub(super) fn split(
    cx: &mut GenericCtx<'_, '_>,
    text: &GenericValue<'_>,
    sep: &GenericValue<'_>,
    position: CursorPosition,
) -> Result<Pull, NativeFault> {
    let sep_len = cx.with_string(sep, str::len)?;
    let start = match position {
        CursorPosition::Start if sep_len == 0 => return Ok(field(0..0, CursorPosition::At(0))),
        CursorPosition::Start => 0,
        CursorPosition::At(offset) => offset,
        CursorPosition::Done => return Ok((None, CursorPosition::Done)),
    };
    if sep_len == 0 {
        let ch = cx
            .with_string(text, |text| {
                text.get(start..).map(|tail| tail.chars().next())
            })?
            .ok_or(NativeFault::Failed("invalid String cursor offset"))?;
        return Ok(match ch {
            Some(ch) => {
                let end = start + ch.len_utf8();
                field(start..end, CursorPosition::At(end))
            }
            None => field(start..start, CursorPosition::Done),
        });
    }
    // Search drops its table before materializing the item, and does not edit
    // the cursor position on cancellation or quota failure.
    Ok(match search::find::<false>(cx, text, sep, start)? {
        Some(end) => field(start..end, CursorPosition::At(end + sep_len)),
        None => field(start..cx.with_string(text, str::len)?, CursorPosition::Done),
    })
}

fn lines(tail: &str, start: usize, poll: Poll<'_>) -> Result<Pull, NativeFault> {
    for (i, chunk) in tail.as_bytes().chunks(WORK_BYTES).enumerate() {
        poll()?;
        if let Some(lf) = chunk.iter().position(|&byte| byte == b'\n') {
            let lf = i * WORK_BYTES + lf;
            let end = if lf > 0 && tail.as_bytes()[lf - 1] == b'\r' {
                lf - 1
            } else {
                lf
            };
            return Ok(field(
                start..start + end,
                CursorPosition::At(start + lf + 1),
            ));
        }
    }
    Ok(field(start..start + tail.len(), CursorPosition::Done))
}

fn whitespace(tail: &str, start: usize, poll: Poll<'_>) -> Result<Pull, NativeFault> {
    let mut word = None;
    let mut next_poll = 0;
    for (offset, ch) in tail.char_indices() {
        if offset >= next_poll {
            poll()?;
            next_poll = offset.saturating_add(WORK_BYTES);
        }
        match (word, ch.is_whitespace()) {
            (Some(first), true) => {
                return Ok(field(
                    start + first..start + offset,
                    CursorPosition::At(start + offset + ch.len_utf8()),
                ));
            }
            (None, false) => word = Some(offset),
            _ => {}
        }
    }
    Ok(match word {
        Some(first) => field(start + first..start + tail.len(), CursorPosition::Done),
        None => (None, CursorPosition::Done),
    })
}

fn field(range: Range<usize>, next: CursorPosition) -> Pull {
    (Some(Preview::Text(range)), next)
}
