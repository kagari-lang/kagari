//! Built-in methods and scoped UTF-8 bodies for the packaged String constructor.
use crate::{
    error::{RuntimeError, reason::IndexError},
    native::{
        assembly::authoring::PendingBinding,
        binding::{Codec, NativeBinding, NativeResult},
        bundled::{
            Binding, CompactBinding,
            core::{arrays::operations::index_argument, identity},
        },
        context::NativeCall,
        primitive::NativePrimitive,
        types::Type,
    },
    value::view::ValueView,
};
use kagari_base::identity::DefinitionKind;
use kagari_types::scalar::BuiltinType;
use std::iter;

type Entry = for<'call> fn(&mut NativeCall<'call>) -> NativeResult<()>;

#[derive(Clone, Copy)]
enum Output {
    Bool,
    String,
    ByteOffset,
}

impl Output {
    fn ty(self, option: impl FnOnce() -> NativeResult<Type>) -> NativeResult<Type> {
        match self {
            Self::Bool => Ok(Type::bool()),
            Self::String => Ok(Type::scalar(BuiltinType::String)),
            Self::ByteOffset => option(),
        }
    }
}

#[derive(Clone, Copy)]
struct Method {
    name: &'static str,
    parameters: &'static [BuiltinType],
    output: Output,
    entry: Entry,
    compact: fn() -> CompactBinding,
}

impl Method {
    fn binding(self, result: Type) -> NativeBinding {
        let codecs: Vec<_> = iter::once(BuiltinType::String)
            .chain(self.parameters.iter().copied())
            .map(|ty| Codec::Exact(Type::scalar(ty)))
            .collect();
        NativeBinding::scoped(codecs, Codec::Exact(result), self.entry)
    }
}

const PATTERN: &[BuiltinType] = &[BuiltinType::String];
const METHODS: &[Method] = &[
    Method {
        name: "is_empty",
        parameters: &[],
        output: Output::Bool,
        entry: is_empty,
        compact: CompactBinding::string_is_empty,
    },
    Method {
        name: "contains",
        parameters: PATTERN,
        output: Output::Bool,
        entry: contains,
        compact: CompactBinding::string_contains,
    },
    Method {
        name: "starts_with",
        parameters: PATTERN,
        output: Output::Bool,
        entry: starts_with,
        compact: CompactBinding::string_starts_with,
    },
    Method {
        name: "ends_with",
        parameters: PATTERN,
        output: Output::Bool,
        entry: ends_with,
        compact: CompactBinding::string_ends_with,
    },
    Method {
        name: "find",
        parameters: PATTERN,
        output: Output::ByteOffset,
        entry: find,
        compact: CompactBinding::string_find,
    },
    Method {
        name: "slice",
        parameters: &[BuiltinType::U64, BuiltinType::U64],
        output: Output::String,
        entry: slice,
        compact: CompactBinding::string_slice,
    },
    Method {
        name: "trim",
        parameters: &[],
        output: Output::String,
        entry: trim,
        compact: CompactBinding::string_trim,
    },
    Method {
        name: "trim_start",
        parameters: &[],
        output: Output::String,
        entry: trim_start,
        compact: CompactBinding::string_trim_start,
    },
    Method {
        name: "trim_end",
        parameters: &[],
        output: Output::String,
        entry: trim_end,
        compact: CompactBinding::string_trim_end,
    },
    Method {
        name: "replace",
        parameters: &[BuiltinType::String, BuiltinType::String],
        output: Output::String,
        entry: replace,
        compact: CompactBinding::string_replace,
    },
];

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    bindings.push(
        Binding::method(
            "impl String",
            "len",
            PendingBinding::implementation_send(length_binding()),
        )
        .with_compact(CompactBinding::string_length()),
    );
    for &method in METHODS {
        let entry = Binding::method(
            "impl String",
            method.name,
            PendingBinding::implementation_with_send(move |view| {
                let result = method.output.ty(|| {
                    view.catalog()
                        .type_reference(&identity::type_id("Option", DefinitionKind::Enum))?
                        .apply([Type::u64()])
                })?;
                Ok(method.binding(result))
            }),
        );
        bindings.push(entry.with_compact((method.compact)()));
    }
}

pub(crate) fn source_default(bindings: &mut Vec<Binding>) {
    bindings.push(
        Binding::method(
            "impl Default for String",
            "default",
            PendingBinding::implementation_send(default_binding()),
        )
        .with_compact(CompactBinding::string_default()),
    );
}

fn length_binding() -> NativeBinding {
    NativeBinding::primitive(NativePrimitive::StringByteLength)
}

fn default_binding() -> NativeBinding {
    NativeBinding::scoped(
        vec![],
        Codec::Exact(Type::scalar(BuiltinType::String)),
        |cx| cx.encode_result(String::new()),
    )
}

fn text<R, const N: usize>(
    cx: &mut NativeCall<'_>,
    indices: [usize; N],
    read: impl FnOnce([&str; N]) -> R,
) -> NativeResult<R> {
    let mut values = [ValueView::unit(); N];
    for (value, index) in values.iter_mut().zip(indices) {
        *value = cx.argument(index)?;
    }
    cx.read_strings(&values, read)
}

fn is_empty(cx: &mut NativeCall<'_>) -> NativeResult<()> {
    let empty = text(cx, [0], |[text]| text.is_empty())?;
    cx.set_result(empty.into())
}

fn contains(cx: &mut NativeCall<'_>) -> NativeResult<()> {
    let result = text(cx, [0, 1], |[text, pattern]| text.contains(pattern))?;
    cx.set_result(result.into())
}

fn starts_with(cx: &mut NativeCall<'_>) -> NativeResult<()> {
    let result = text(cx, [0, 1], |[text, pattern]| text.starts_with(pattern))?;
    cx.set_result(result.into())
}

fn ends_with(cx: &mut NativeCall<'_>) -> NativeResult<()> {
    let result = text(cx, [0, 1], |[text, pattern]| text.ends_with(pattern))?;
    cx.set_result(result.into())
}

fn find(cx: &mut NativeCall<'_>) -> NativeResult<()> {
    let result = text(cx, [0, 1], |[text, pattern]| {
        text.find(pattern).map(|index| index as u64)
    })?;
    cx.encode_result(result)
}

fn slice(cx: &mut NativeCall<'_>) -> NativeResult<()> {
    let start = index_argument(cx, 1)?;
    let end = index_argument(cx, 2)?;
    let result = text(cx, [0], |[source]| {
        usize::try_from(start).ok().zip(usize::try_from(end).ok())
            .and_then(|(start, end)| source.get(start..end)).map(str::to_owned)
    })?.ok_or_else(|| RuntimeError::from(IndexError::Provider(format!("String slice {start}..{end} requires ordered byte offsets within bounds and on UTF-8 boundaries"))))?;
    cx.encode_result(result)
}

fn trim(cx: &mut NativeCall<'_>) -> NativeResult<()> {
    let result = text(cx, [0], |[text]| text.trim().to_owned())?;
    cx.encode_result(result)
}

fn trim_start(cx: &mut NativeCall<'_>) -> NativeResult<()> {
    let result = text(cx, [0], |[text]| text.trim_start().to_owned())?;
    cx.encode_result(result)
}

fn trim_end(cx: &mut NativeCall<'_>) -> NativeResult<()> {
    let result = text(cx, [0], |[text]| text.trim_end().to_owned())?;
    cx.encode_result(result)
}

fn replace(cx: &mut NativeCall<'_>) -> NativeResult<()> {
    let result = text(cx, [0, 1, 2], |[text, from, to]| text.replace(from, to))?;
    cx.encode_result(result)
}
