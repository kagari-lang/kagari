//! Sealed Compact Native adapters for the authored propagation carrier.
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{
    CompactProviders, Engine, HostPackage, Managed, ManagedOutput, NativeCtx, NativeEnum,
    NativeEnumVariant, NativeFault, NativeFn, NativeNominalSchema, NativeRef, NativeStruct, typed,
};
use std::{convert::Infallible, marker::PhantomData};

use crate::try_carrier;

struct Carrier;

impl NativeNominalSchema for Carrier {
    const PACKAGE: &'static str = "external";
    const MODULE: &'static [&'static str] = &["try_carrier"];
    const NAME: &'static str = "Carrier";
}

struct OptionSchema;

impl NativeNominalSchema for OptionSchema {
    const PACKAGE: &'static str = "kagari-core";
    const MODULE: &'static [&'static str] = &["option"];
    const NAME: &'static str = "Option";
}

struct Flow;

impl NativeNominalSchema for Flow {
    const PACKAGE: &'static str = "kagari-core";
    const MODULE: &'static [&'static str] = &["ops"];
    const NAME: &'static str = "ControlFlow";
}

struct Payload;

impl NativeNominalSchema for Payload {
    const PACKAGE: &'static str = try_carrier::APPLICATION;
    const MODULE: &'static [&'static str] = &[];
    const NAME: &'static str = "FeaturePayload";
}

type PayloadRef = NativeStruct<Payload>;
type Residual = NativeEnum<OptionSchema, (Infallible,)>;
type CarrierOf<T> = NativeEnum<Carrier, (T,)>;
type FlowOf<T> = NativeEnum<Flow, (Managed<Residual>, T)>;

struct FromOutput;

impl NativeFn for FromOutput {
    type Args = (Managed<PayloadRef>,);
    type Output = ManagedOutput<CarrierOf<Managed<PayloadRef>>>;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (value,): (NativeRef<'call, Managed<PayloadRef>>,),
    ) -> Result<Self::Output, NativeFault> {
        let value = cx.enum_reference_field(&value)?;
        cx.construct_enum(&NativeEnumVariant::new::<Carrier>("Data"), [value])
    }
}

struct Branch<T>(PhantomData<T>);

macro_rules! branch {
    ($item:ty) => {
        impl NativeFn for Branch<$item> {
            type Args = (Managed<CarrierOf<$item>>,);
            type Output = ManagedOutput<FlowOf<$item>>;

            fn call<'call>(
                cx: &mut NativeCtx<'call, '_>,
                (carrier,): (NativeRef<'call, Managed<CarrierOf<$item>>>,),
            ) -> Result<Self::Output, NativeFault> {
                let data = NativeEnumVariant::new::<Carrier>("Data");
                let stop = NativeEnumVariant::new::<Carrier>("Stop");
                let (variant, payload) = if cx.enum_is_variant(&carrier, &data)? {
                    ("Continue", cx.enum_field(&carrier, &data, 0)?)
                } else if cx.enum_is_variant(&carrier, &stop)? {
                    let residual = cx.construct_enum::<OptionSchema, (Infallible,), 0>(
                        &NativeEnumVariant::new::<OptionSchema>("None"),
                        [],
                    )?;
                    ("Break", cx.enum_result_field(residual))
                } else {
                    return Err(NativeFault::Failed(
                        "unexpected propagation carrier variant",
                    ));
                };
                // Force collection before publishing the next enum. The boxed
                // Option has no root outside the staged Native field.
                for _ in 0..1024 {
                    drop(cx.construct_enum::<Carrier, ($item,), 0>(&stop, [])?);
                }
                cx.construct_enum(&NativeEnumVariant::new::<Flow>(variant), [payload])
            }
        }
    };
}

branch!(i32);
branch!(Managed<PayloadRef>);

struct FromResidual<T>(PhantomData<T>);

macro_rules! from_residual {
    ($item:ty) => {
        impl NativeFn for FromResidual<$item> {
            type Args = (Managed<Residual>,);
            type Output = ManagedOutput<CarrierOf<$item>>;

            fn call<'call>(
                cx: &mut NativeCtx<'call, '_>,
                (residual,): (NativeRef<'call, Managed<Residual>>,),
            ) -> Result<Self::Output, NativeFault> {
                if !cx
                    .enum_is_variant(&residual, &NativeEnumVariant::new::<OptionSchema>("None"))?
                {
                    return Err(NativeFault::Failed("uninhabited residual"));
                }
                cx.construct_enum(&NativeEnumVariant::new::<Carrier>("Stop"), [])
            }
        }
    };
}

from_residual!(i32);
from_residual!(&'static str);
from_residual!(Managed<PayloadRef>);

pub(super) fn engine(cancel: &CancellationToken) -> Engine {
    install::<FromResidual<&'static str>>(cancel)
}

pub(super) fn engine_with_wrong_residual(cancel: &CancellationToken) -> Engine {
    install::<FromResidual<i32>>(cancel)
}

fn install<R: NativeFn>(cancel: &CancellationToken) -> Engine {
    let modules = [try_carrier::provider()];
    let core = CompactProviders::core(cancel).unwrap();
    HostPackage::install_with_providers(core, &modules, cancel, |package| {
        let branch = try_carrier::method("branch");
        package.bind_native(&branch, typed::<Branch<i32>>())?;
        package.bind_native(&branch, typed::<Branch<Managed<PayloadRef>>>())?;
        let residual = try_carrier::method("from_residual");
        package.bind_native(&residual, typed::<FromResidual<Managed<PayloadRef>>>())?;
        package.bind_native(&residual, typed::<R>())?;
        package.bind_native(&try_carrier::method("from_output"), typed::<FromOutput>())
    })
    .unwrap()
    .0
}
