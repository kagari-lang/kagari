//! Optional methods and scoped UTF-8 bodies for the packaged String constructor.
use crate::{
    foundation::{arrays::operations::index_argument, default_impl, enumeration},
    identity,
    source::Binding,
};
use kagari_common::identity::DefinitionKind;
use kagari_runtime::{
    error::{RuntimeError, reason::IndexError},
    native::{
        assembly::{authoring::PendingBinding, draft::ModuleDraft},
        binding::{Codec, NativeBinding, NativeResult},
        context::NativeCall,
        declarations::MethodDecl,
        primitive::NativePrimitive,
        types::Type,
    },
    value::view::ValueView,
};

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
    parameters: &'static [(&'static str, BuiltinType)],
    output: Output,
    entry: Entry,
    description: &'static str,
    example: &'static str,
}

impl Method {
    fn binding(self, result: Type) -> NativeBinding {
        let codecs: Vec<_> = iter::once(BuiltinType::String)
            .chain(self.parameters.iter().map(|&(_, ty)| ty))
            .map(|ty| Codec::Exact(Type::scalar(ty)))
            .collect();
        NativeBinding::scoped(codecs, Codec::Exact(result), self.entry)
    }
}

const PATTERN: &[(&str, BuiltinType)] = &[("pattern", BuiltinType::String)];
const METHODS: &[Method] = &[
    Method {
        name: "is_empty",
        parameters: &[],
        output: Output::Bool,
        entry: is_empty,
        description: "Return whether the string has no bytes.",
        example: "",
    },
    Method {
        name: "contains",
        parameters: PATTERN,
        output: Output::Bool,
        entry: contains,
        description: "Test for a literal substring; the empty pattern matches.",
        example: "\"a\"",
    },
    Method {
        name: "starts_with",
        parameters: PATTERN,
        output: Output::Bool,
        entry: starts_with,
        description: "Test for a literal prefix; the empty pattern matches.",
        example: "\"a\"",
    },
    Method {
        name: "ends_with",
        parameters: PATTERN,
        output: Output::Bool,
        entry: ends_with,
        description: "Test for a literal suffix; the empty pattern matches.",
        example: "\"a\"",
    },
    Method {
        name: "find",
        parameters: PATTERN,
        output: Output::ByteOffset,
        entry: find,
        description: "Return the first matching byte offset, or None. An empty pattern matches at zero.",
        example: "\"a\"",
    },
    Method {
        name: "slice",
        parameters: &[("start", BuiltinType::U64), ("end", BuiltinType::U64)],
        output: Output::String,
        entry: slice,
        description: "Copy the half-open byte range. Invalid order, bounds or UTF-8 boundaries trap.",
        example: "0, 1",
    },
    Method {
        name: "trim",
        parameters: &[],
        output: Output::String,
        entry: trim,
        description: "Remove Unicode whitespace from both ends.",
        example: "",
    },
    Method {
        name: "trim_start",
        parameters: &[],
        output: Output::String,
        entry: trim_start,
        description: "Remove leading Unicode whitespace.",
        example: "",
    },
    Method {
        name: "trim_end",
        parameters: &[],
        output: Output::String,
        entry: trim_end,
        description: "Remove trailing Unicode whitespace.",
        example: "",
    },
    Method {
        name: "replace",
        parameters: &[("from", BuiltinType::String), ("to", BuiltinType::String)],
        output: Output::String,
        entry: replace,
        description: "Replace all non-overlapping literal matches. An empty pattern inserts at Unicode scalar boundaries, including both ends.",
        example: "\"a\", \"b\"",
    },
];

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    bindings.push(Binding::method(
        "impl String",
        "len",
        PendingBinding::implementation_send(length_binding()),
    ));
    for &method in METHODS {
        bindings.push(Binding::method(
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
        ));
    }
}

pub(crate) fn source_default(bindings: &mut Vec<Binding>) {
    bindings.push(Binding::method(
        "impl Default for String",
        "default",
        PendingBinding::implementation_send(default_binding()),
    ));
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

fn documented(method: MethodDecl, text: &str, name: &str, arguments: &str) -> MethodDecl {
    method.documentation(format!("{text}\n\n# Examples\n\n```kgr\nfn example(values: String) {{ val result = values.{name}({arguments}); }}\n```"))
}

pub(super) fn declare(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    let string = Type::scalar(BuiltinType::String);
    let option = enumeration(module, "Option")?.apply([Type::u64()])?;
    module.inherent(string, |methods| {
        methods.define(
            documented(
                MethodDecl::instance("len").returns(Type::u64()),
                "Return the UTF-8 byte length.",
                "len",
                "",
            )
            .implementation_send(length_binding()),
        )?;
        for &method in METHODS {
            let result = method.output.ty(|| Ok(option.clone()))?;
            let mut declaration = MethodDecl::instance(method.name).returns(result.clone());
            for &(name, ty) in method.parameters {
                declaration = declaration.parameter(name, Type::scalar(ty));
            }
            methods.define(
                documented(declaration, method.description, method.name, method.example)
                    .implementation_send(method.binding(result)),
            )?;
        }
        Ok(())
    })
}

pub(super) fn default(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    default_impl(
        module,
        Type::scalar(BuiltinType::String),
        default_binding(),
        "Return an empty immutable String.",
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
