//! Install the independently emitted enum provider in a frontend-free process.
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_runtime::{
    compact::{
        CompactProviders, Engine, HostPackage, InstallError, Managed, ManagedOutput, NativeArray,
        NativeCtx, NativeEnum, NativeEnumField, NativeEnumVariant, NativeFault, NativeFn,
        NativeLinkFault, NativeNominalSchema, NativeRef, NativeStruct, RuntimeLimits, typed,
    },
    error::RuntimeErrorKind,
};
use std::{env, fs, marker::PhantomData};

#[path = "../support/native_enum_fixture.rs"]
mod fixture;

use self::fixture::function;

struct Event;

impl NativeNominalSchema for Event {
    const PACKAGE: &'static str = "external";
    const MODULE: &'static [&'static str] = &["enums"];
    const NAME: &'static str = "Event";
}

struct Other;

impl NativeNominalSchema for Other {
    const PACKAGE: &'static str = "external";
    const MODULE: &'static [&'static str] = &["enums"];
    const NAME: &'static str = "Other";
}

type Values = NativeArray<i32>;
type Inner = NativeEnum<Event, (Values,)>;
type Nested = NativeEnum<Event, (Managed<Inner>,)>;
type ScalarEvent = NativeEnum<Event, (i32,)>;

struct Payload;

impl NativeNominalSchema for Payload {
    const PACKAGE: &'static str = "external";
    const MODULE: &'static [&'static str] = &["enums"];
    const NAME: &'static str = "Payload";
}

type PayloadRef = NativeStruct<Payload>;
type StructEvent = NativeEnum<Event, (Managed<PayloadRef>,)>;

struct MakeReference<T>(PhantomData<T>);

macro_rules! make_reference {
    ($value:ty, $result:ty) => {
        impl NativeFn for MakeReference<$value> {
            type Args = (Managed<$value>, i32);
            type Output = ManagedOutput<$result>;

            fn call<'call>(
                cx: &mut NativeCtx<'call, '_>,
                (value, sequence): (NativeRef<'call, Managed<$value>>, i32),
            ) -> Result<Self::Output, NativeFault> {
                let value = cx.enum_reference_field(&value)?;
                cx.construct_enum(
                    &NativeEnumVariant::new::<Event>("Data"),
                    [value, NativeEnumField::scalar(sequence)],
                )
            }
        }
    };
}

make_reference!(Values, Inner);
make_reference!(Inner, Nested);
make_reference!(PayloadRef, StructEvent);

const MAKE: u8 = 0;
const WRONG_PAYLOAD: u8 = 1;
const WRONG_COUNT: u8 = 2;
const FOREIGN_VARIANT: u8 = 3;
const CLOSED: u8 = 4;

struct MakeScalar<const OP: u8>;

impl<const OP: u8> NativeFn for MakeScalar<OP> {
    type Args = (i32, i32);
    type Output = ManagedOutput<ScalarEvent>;

    fn call(
        cx: &mut NativeCtx<'_, '_>,
        (value, sequence): (i32, i32),
    ) -> Result<Self::Output, NativeFault> {
        let data = NativeEnumVariant::new::<Event>("Data");
        let value = NativeEnumField::scalar(value);
        match OP {
            MAKE => cx.construct_enum(&data, [value, NativeEnumField::scalar(sequence)]),
            WRONG_PAYLOAD => cx.construct_enum(&data, [value, NativeEnumField::scalar(true)]),
            WRONG_COUNT => cx.construct_enum(&data, [value]),
            FOREIGN_VARIANT => cx.construct_enum(
                &NativeEnumVariant::new::<Other>("Data"),
                [value, NativeEnumField::scalar(sequence)],
            ),
            CLOSED => cx.construct_enum(&NativeEnumVariant::new::<Event>("Closed"), []),
            _ => unreachable!(),
        }
    }
}

struct ReadScalar<const WRONG_VARIANT: bool, const INDEX: usize>;

impl<const WRONG_VARIANT: bool, const INDEX: usize> NativeFn for ReadScalar<WRONG_VARIANT, INDEX> {
    type Args = (Managed<ScalarEvent>,);
    type Output = i32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (event,): (NativeRef<'call, Managed<ScalarEvent>>,),
    ) -> Result<i32, NativeFault> {
        let variant =
            NativeEnumVariant::new::<Event>(if WRONG_VARIANT { "Closed" } else { "Data" });
        cx.enum_scalar_field(&event, &variant, INDEX)
    }
}

struct IsData;

impl NativeFn for IsData {
    type Args = (Managed<ScalarEvent>,);
    type Output = bool;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (event,): (NativeRef<'call, Managed<ScalarEvent>>,),
    ) -> Result<bool, NativeFault> {
        cx.enum_is_variant(&event, &NativeEnumVariant::new::<Event>("Data"))
    }
}

struct RoundtripNested;

impl NativeFn for RoundtripNested {
    type Args = (Managed<Nested>,);
    type Output = ManagedOutput<Nested>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (event,): (NativeRef<'call, Managed<Nested>>,),
    ) -> Result<Self::Output, NativeFault> {
        let closed = NativeEnumVariant::new::<Event>("Closed");
        // Force a collection inside the callback on the test actor's small heap.
        for _ in 0..1024 {
            drop(cx.construct_enum::<Event, (Managed<Inner>,), 0>(&closed, [])?);
        }
        cx.return_reference(&event)
    }
}

struct RoundtripScalar;

impl NativeFn for RoundtripScalar {
    type Args = (Managed<ScalarEvent>,);
    type Output = ManagedOutput<ScalarEvent>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (event,): (NativeRef<'call, Managed<ScalarEvent>>,),
    ) -> Result<Self::Output, NativeFault> {
        cx.return_reference(&event)
    }
}

struct WrongNominal;

impl NativeFn for WrongNominal {
    type Args = (Managed<Nested>,);
    type Output = ManagedOutput<NativeEnum<Other>>;

    fn call<'call>(
        _: &mut NativeCtx<'call, '_>,
        _: (NativeRef<'call, Managed<Nested>>,),
    ) -> Result<Self::Output, NativeFault> {
        panic!("a wrongly typed Native adapter must never execute");
    }
}

fn install<R: NativeFn>(cancel: &CancellationToken) -> Result<Engine, InstallError> {
    let modules = [fixture::provider()];
    let providers = CompactProviders::core(cancel).unwrap();
    HostPackage::install_with_providers(providers, &modules, cancel, |package| {
        package.bind_native(&function("make_array"), typed::<MakeReference<Values>>())?;
        package.bind_native(&function("make_nested"), typed::<MakeReference<Inner>>())?;
        package.bind_native(
            &function("make_payload"),
            typed::<MakeReference<PayloadRef>>(),
        )?;
        package.bind_native(&function("make_scalar"), typed::<MakeScalar<MAKE>>())?;
        package.bind_native(
            &function("wrong_payload"),
            typed::<MakeScalar<WRONG_PAYLOAD>>(),
        )?;
        package.bind_native(&function("wrong_count"), typed::<MakeScalar<WRONG_COUNT>>())?;
        package.bind_native(
            &function("foreign_variant"),
            typed::<MakeScalar<FOREIGN_VARIANT>>(),
        )?;
        package.bind_native(&function("closed"), typed::<MakeScalar<CLOSED>>())?;
        package.bind_native(&function("sequence"), typed::<ReadScalar<false, 1>>())?;
        package.bind_native(&function("wrong_field"), typed::<ReadScalar<false, 2>>())?;
        package.bind_native(&function("wrong_variant"), typed::<ReadScalar<true, 0>>())?;
        package.bind_native(&function("is_data"), typed::<IsData>())?;
        package.bind_native(&function("roundtrip_scalar"), typed::<RoundtripScalar>())?;
        package.bind_native(&function("roundtrip_nested"), typed::<R>())
    })
    .map(|(engine, ())| engine)
}

fn artifact(cancel: &CancellationToken) -> VerifiedCompactProgram {
    let path = env::var_os("KAGARI_NATIVE_ENUM_ARTIFACT")
        .expect("run scripts/check_features.py --native-enums-only to emit the enum fixture");
    let bytes = fs::read(path).unwrap();
    let artifact = CompactArtifact::from_bytes(&bytes, cancel).unwrap();
    assert!(artifact.source_package().is_none());
    artifact.into_parts().0
}

#[test]
fn source_free_native_enums_retain_nested_payloads() {
    let cancel = CancellationToken::default();
    let engine = install::<RoundtripNested>(&cancel).unwrap();
    let program = engine.link(artifact(&cancel), &cancel).unwrap();
    let values = program.bind::<(), i32>("native_enum_values").unwrap();
    let aliases = program
        .bind::<(), i32>("native_enum_preserves_array_identity")
        .unwrap();
    let scalars = program.bind::<(), i32>("scalar_variants").unwrap();
    let record = program
        .bind::<(), i32>("native_enum_preserves_struct_payload")
        .unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8 * 1024,
        frames: 64,
        ..RuntimeLimits::default()
    });
    for _ in 0..if cfg!(miri) { 1 } else { 8 } {
        assert_eq!(actor.call_with_cancel(values, (), &cancel).unwrap(), 42);
        assert_eq!(actor.call_with_cancel(aliases, (), &cancel).unwrap(), 42);
        assert_eq!(actor.call_with_cancel(scalars, (), &cancel).unwrap(), 42);
        assert_eq!(actor.call_with_cancel(record, (), &cancel).unwrap(), 42);
    }
}

#[test]
fn native_enum_operations_check_variant_owner_tag_and_fields() {
    let cancel = CancellationToken::default();
    let engine = install::<RoundtripNested>(&cancel).unwrap();
    let program = engine.link(artifact(&cancel), &cancel).unwrap();
    let values = program.bind::<(), i32>("native_enum_values").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8 * 1024,
        frames: 64,
        ..RuntimeLimits::default()
    });
    let layout = "object does not match the linked aggregate layout";
    for (entry, kind, diagnostic) in [
        (
            "reject_wrong_payload",
            RuntimeErrorKind::EngineFault,
            layout,
        ),
        ("reject_wrong_count", RuntimeErrorKind::EngineFault, layout),
        (
            "reject_foreign_variant",
            RuntimeErrorKind::HostCallFailure,
            "Native enum variant belongs to a different declaration",
        ),
        (
            "reject_wrong_field",
            RuntimeErrorKind::HostCallFailure,
            "Native enum field index is out of range",
        ),
        (
            "reject_wrong_variant",
            RuntimeErrorKind::ScriptTrap,
            "enum payload expected variant 1, found 0",
        ),
    ] {
        let call = program.bind::<(), ()>(entry).unwrap();
        // One failure could leave a leaked object within the actor's budget.
        // Replaying the complete failing call forces those scopes to be reclaimed.
        for _ in 0..1024 {
            let error = actor.call_with_cancel(call, (), &cancel).unwrap_err();
            assert_eq!(error.kind(), kind, "{entry}: {error}");
            assert!(error.to_string().contains(diagnostic), "{entry}: {error}");
        }
        assert_eq!(actor.call_with_cancel(values, (), &cancel).unwrap(), 42);
    }
}

#[test]
fn wrong_closed_native_enum_result_is_rejected_at_installation() {
    let error = install::<WrongNominal>(&CancellationToken::default())
        .err()
        .expect("an unrelated enum cannot satisfy the declared result");
    let InstallError::Native {
        declaration,
        source,
    } = error
    else {
        panic!("unexpected installation error: {error}");
    };
    assert_eq!(declaration, function("roundtrip_nested"));
    assert_eq!(source, NativeLinkFault::Mismatch);
}
