//! Lazy, alias-sharing UTF-8 cursors for `kagari-alloc::string`.

mod scan;

#[cfg(test)]
mod tests;

use std::marker::PhantomData;

use kagari_types::scalar::BuiltinType;

use crate::{
    native::{
        binding::{NativeFault, storage::GenericLane},
        bundled::{CompactBinding, StorageBinding},
        generic::{GenericNativeFn, GenericParam, GenericResult},
        managed::NativeTarget,
    },
    vm::native::generic::{GenericCtx, GenericOutput, cursor::CursorPosition},
};

use self::scan::{Kind, Preview};

const STRING: GenericParam = GenericParam::Builtin(BuiltinType::String);
const CHAR: GenericParam = GenericParam::Builtin(BuiltinType::Char);
const BYTE: GenericParam = GenericParam::Builtin(BuiltinType::U8);
const SOURCE: usize = 0;
const SEPARATOR: usize = 1;

trait Cursor: 'static {
    const NAME: &'static str;
    const KIND: Kind;
    const RESULT: GenericResult;
    const TARGET: NativeTarget = NativeTarget::new("kagari-alloc", &["string"], Self::NAME);
    const OWNER: GenericParam = GenericParam::Managed {
        target: Self::TARGET,
        arguments: &[],
    };

    fn storage() -> StorageBinding {
        let lanes: &[_] = match Self::KIND {
            Kind::Split => &[GenericLane::String, GenericLane::String],
            _ => &[GenericLane::String],
        };
        StorageBinding::generic::<CursorPosition>(Self::TARGET, lanes)
    }
}

macro_rules! cursor_types {
    ($(($kind:ident, $new:ident, $next:ident, $result:expr)),+ $(,)?) => {
        $(
            struct $kind;

            impl Cursor for $kind {
                const NAME: &'static str = stringify!($kind);
                const KIND: Kind = Kind::$kind;
                const RESULT: GenericResult = $result;
            }
        )+

        impl CompactBinding {
            $(
                pub(crate) fn $new() -> Self {
                    Self::generic::<New<$kind>>()
                }

                pub(crate) fn $next() -> Self {
                    Self::generic::<Next<$kind>>()
                }
            )+
        }

        impl StorageBinding {
            pub(crate) fn string_cursors() -> [Self; 6] {
                [$($kind::storage()),+]
            }
        }
    };
}

cursor_types!(
    (
        Chars,
        string_chars,
        string_chars_next,
        GenericResult::Option(CHAR)
    ),
    (
        CharIndices,
        string_char_indices,
        string_char_indices_next,
        GenericResult::OptionScalarPair(BuiltinType::U64, BuiltinType::Char)
    ),
    (
        Bytes,
        string_bytes,
        string_bytes_next,
        GenericResult::Option(BYTE)
    ),
    (
        Lines,
        string_lines,
        string_lines_next,
        GenericResult::Option(STRING)
    ),
    (
        Split,
        string_split,
        string_split_next,
        GenericResult::Option(STRING)
    ),
    (
        SplitWhitespace,
        string_split_whitespace,
        string_split_whitespace_next,
        GenericResult::Option(STRING)
    ),
);

struct New<C>(PhantomData<fn() -> C>);

impl<C: Cursor> GenericNativeFn for New<C> {
    const PARAMETERS: &'static [GenericParam] = match C::KIND {
        Kind::Split => &[STRING, STRING],
        _ => &[STRING],
    };
    const RESULT: GenericResult = GenericResult::Value(C::OWNER);

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let source = cx.arg(SOURCE)?;
        let owner = cx.alloc(CursorPosition::Start)?;
        let source_lane = cx.lane(&owner, SOURCE)?;
        if matches!(C::KIND, Kind::Split) {
            let separator = cx.arg(SEPARATOR)?;
            let separator_lane = cx.lane(&owner, SEPARATOR)?;
            cx.resize::<CursorPosition>(&owner, &[(source_lane, 1), (separator_lane, 1)])?;
            cx.push::<CursorPosition>(&owner, separator_lane, &separator)?;
        } else {
            cx.resize::<CursorPosition>(&owner, &[(source_lane, 1)])?;
        }
        cx.push::<CursorPosition>(&owner, source_lane, &source)?;
        Ok(GenericOutput::Value(owner))
    }
}

struct Next<C>(PhantomData<fn() -> C>);

impl<C: Cursor> GenericNativeFn for Next<C> {
    const PARAMETERS: &'static [GenericParam] = &[C::OWNER];
    const RESULT: GenericResult = C::RESULT;

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        let owner = cx.arg(0)?;
        let before = cx.read(&owner, |position: &CursorPosition| *position)?;
        if before == CursorPosition::Done {
            return Ok(match C::KIND {
                Kind::CharIndices => GenericOutput::OptionPair(None),
                _ => GenericOutput::Option(None),
            });
        }
        let source = cx.get::<CursorPosition>(&owner, cx.lane(&owner, SOURCE)?, 0)?;
        let (item, after) = if matches!(C::KIND, Kind::Split) {
            let separator = cx.get::<CursorPosition>(&owner, cx.lane(&owner, SEPARATOR)?, 0)?;
            scan::split(cx, &source, &separator, before)?
        } else {
            let poll = &mut || cx.check_cancel();
            cx.with_string(&source, |text| scan::pull(C::KIND, text, before, poll))??
        };
        let output = match item {
            Some(Preview::Char(ch)) => GenericOutput::Option(Some(cx.scalar(ch)?)),
            Some(Preview::CharIndex(offset, ch)) => {
                GenericOutput::OptionPair(Some([cx.scalar(offset as u64)?, cx.scalar(ch)?]))
            }
            Some(Preview::Byte(byte)) => GenericOutput::Option(Some(cx.scalar(byte)?)),
            Some(Preview::Text(range)) => {
                GenericOutput::Option(Some(cx.string_range(&source, range)?))
            }
            None if matches!(C::KIND, Kind::CharIndices) => GenericOutput::OptionPair(None),
            None => GenericOutput::Option(None),
        };
        cx.finish_string_cursor(owner, before, after, output)
    }
}
