//! Serde codecs over the declared Kagari DOM. No VM callback implements a DOM accessor.
mod parse;
mod write;

use kagari_runtime::{
    compact::{
        GenericAdapter, GenericCtx, GenericOutput, GenericParam, GenericResult, GenericValue,
        GenericVariant, Managed, NativeEnum, NativeFault, NativeNominalSchema, NativeStruct,
    },
    native::bundled::{Binding, NativeModule, hash_requirement, partial_eq_requirements},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::portable::JsonLimits;

macro_rules! schema {
    ($name:ident, $package:literal, $module:literal, $item:literal) => {
        struct $name;

        impl NativeNominalSchema for $name {
            const PACKAGE: &'static str = $package;
            const MODULE: &'static [&'static str] = &[$module];
            const NAME: &'static str = $item;
        }
    };
}

schema!(Dom, "kagari-std", "json", "JsonValue");
schema!(ErrorKind, "kagari-std", "json", "JsonErrorKind");
schema!(Error, "kagari-std", "json", "JsonError");
schema!(Location, "kagari-std", "json", "JsonLocation");
schema!(Outcome, "kagari-core", "result", "Result");
schema!(Optional, "kagari-core", "option", "Option");

type LocationArgs = (Managed<NativeStruct<Location>>,);
type ErrorValue = Managed<NativeStruct<Error>>;
type ParseArgs = (Managed<NativeEnum<Dom>>, ErrorValue);
type WriteArgs = (&'static str, ErrorValue);

const STRING: GenericParam = GenericParam::Builtin(BuiltinType::String);
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);
const VALUE: GenericParam = GenericParam::exact::<NativeEnum<Dom>>();
const PARSED: GenericResult =
    GenericResult::Value(GenericParam::exact::<NativeEnum<Outcome, ParseArgs>>());
const WRITTEN: GenericResult =
    GenericResult::Value(GenericParam::exact::<NativeEnum<Outcome, WriteArgs>>());

const ERROR: GenericParam = GenericParam::exact::<NativeStruct<Error>>();
const KIND: GenericParam = GenericParam::exact::<NativeEnum<ErrorKind>>();
const SITE: GenericParam = GenericParam::exact::<NativeEnum<Optional, LocationArgs>>();
const LOCATION: GenericParam = GenericParam::exact::<NativeStruct<Location>>();

// The writer receives JsonValue directly. Parsing reaches it through Result.
const PARSE_LAYOUTS: &[GenericParam] = &[VALUE, ERROR, KIND, SITE, LOCATION];

pub(crate) fn register(m: &mut NativeModule, limits: JsonLimits) {
    let input = limits.max_input_bytes.unwrap_or(u64::MAX);
    let output = limits.max_output_bytes.unwrap_or(u64::MAX);
    let parsers = [
        (
            "parse",
            GenericAdapter::configured(&[STRING], PARSED, move |cx| parse::parse(cx, input, false)),
        ),
        (
            "parse_with_limits",
            GenericAdapter::configured(&[STRING, U64, U64], PARSED, move |cx| {
                parse::parse(cx, input, true)
            }),
        ),
    ];
    for (name, adapter) in parsers {
        let adapter = adapter.with_nominals(PARSE_LAYOUTS);
        // Map insertion uses the same ordered protocol witnesses as HashMap.
        m.bind(
            Binding::function(name, adapter).with_requirements(|_, catalog| {
                let key = Ty::builtin(BuiltinType::String);
                let mut requirements = vec![hash_requirement(catalog, key.clone())?];
                requirements.extend(partial_eq_requirements(catalog, vec![key])?);
                Ok(requirements)
            }),
        );
    }
    for (name, adapter) in [
        (
            "stringify",
            GenericAdapter::configured(&[VALUE], WRITTEN, move |cx| {
                write::stringify(cx, output, false)
            }),
        ),
        (
            "stringify_pretty",
            GenericAdapter::configured(&[VALUE, U64], WRITTEN, move |cx| {
                write::stringify(cx, output, true)
            }),
        ),
    ] {
        m.function(name, adapter.with_nominals(&PARSE_LAYOUTS[1..]));
    }
}

fn finish<'a>(
    cx: &mut GenericCtx<'a, '_>,
    variant: GenericVariant<'a>,
    payload: GenericValue<'a>,
) -> Result<GenericOutput<'a>, NativeFault> {
    cx.construct_enum(&variant, [&payload])
        .map(GenericOutput::Value)
}

fn error<'a>(
    cx: &mut GenericCtx<'a, '_>,
    kind: &str,
    location: Option<[u64; 3]>,
) -> Result<GenericValue<'a>, NativeFault> {
    let kind = cx.construct_enum(&cx.enum_variant::<ErrorKind, ()>(kind)?, [])?;
    let location = if let Some([offset, line, column]) = location {
        let value = cx.construct_struct::<Location, (), 3>([
            ("byte_offset", &cx.scalar(offset)?),
            ("line", &cx.scalar(line)?),
            ("column", &cx.scalar(column)?),
        ])?;
        cx.construct_enum(
            &cx.enum_variant::<Optional, LocationArgs>("Some")?,
            [&value],
        )?
    } else {
        cx.construct_enum(&cx.enum_variant::<Optional, LocationArgs>("None")?, [])?
    };
    cx.construct_struct::<Error, (), 2>([("kind", &kind), ("location", &location)])
}
