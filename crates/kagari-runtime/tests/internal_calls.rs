//! Script and Native calls from one warmed actor, including an exact Native loan.
use std::{cell::Cell, hint::black_box, slice, time::Instant};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind, executable::ExecutableModule,
    native::NativeStorageLayout, reference::ReferenceAccess,
};
use kagari_runtime::{
    compact::{
        CompactProviders, HostPackage, ManagedOutput, ManagedType, NativeCtx, NativeFault,
        NativeFn, NativeLoanFn, NativeRef, NativeRoot, NativeTarget, Parameter, Program,
        SharedReceiver, typed,
    },
    native_data,
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    authored_fixture::{compile, function, native_decl},
    native_allocations_counter::measured,
};

thread_local! {
    static CALLBACKS: Cell<usize> = const { Cell::new(0) };
}

native_data! { struct Point { value: i32 } }

impl ManagedType for Point {
    const TARGET: NativeTarget = NativeTarget::new("example", &["internal"], "Point");
}

struct Empty;

impl NativeFn for Empty {
    type Args = ();
    type Output = ();

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<(), NativeFault> {
        callback();
        Ok(())
    }
}

struct Scalar;

impl NativeFn for Scalar {
    type Args = (i32,);
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, (value,): (i32,)) -> Result<i32, NativeFault> {
        callback();
        Ok(value)
    }
}

struct Owned;

impl NativeFn for Owned {
    type Args = (&'static str,);
    type Output = i32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (value,): (NativeRef<'call, str>,),
    ) -> Result<i32, NativeFault> {
        callback();
        let value = cx.string(&value)?.to_owned();
        assert_eq!(value, "runtime");
        Ok(black_box(value).len() as i32)
    }
}

struct Create;

impl NativeFn for Create {
    type Args = ();
    type Output = ManagedOutput<Point>;

    fn call(cx: &mut NativeCtx<'_, '_>, (): ()) -> Result<Self::Output, NativeFault> {
        cx.alloc_payload(Point { value: 7 })
    }
}

struct Read;

impl NativeLoanFn for Read {
    type Receiver = SharedReceiver<Point>;
    type Args = ();
    type Output = i32;

    fn call(_: &CancellationToken, point: &Point, (): ()) -> Result<i32, NativeFault> {
        callback();
        Ok(point.value)
    }
}

fn callback() {
    CALLBACKS.set(CALLBACKS.get() + 1);
}

fn program(cancel: &CancellationToken) -> Program {
    let identity = ModuleIdentity::new("example", ["internal"]).unwrap();
    let owner = DefinitionId::root(identity.clone()).unwrap();
    let raw_empty = function(&owner, "raw_empty");
    let raw_scalar = function(&owner, "raw_scalar");
    let typed_empty = function(&owner, "typed_empty");
    let typed_scalar = function(&owner, "typed_scalar");
    let owned = function(&owner, "owned");
    let point = function(&owner, "point");
    let storage = owner.child(DefinitionKind::NativeType, "Point", 0).unwrap();
    let implementation = owner.child(DefinitionKind::Impl, "", 0).unwrap();
    let read = implementation
        .child(DefinitionKind::Method, "read", 0)
        .unwrap();
    let int = Ty::builtin(BuiltinType::I32);
    let unit = Ty::builtin(BuiltinType::Unit);
    let string = Ty::builtin(BuiltinType::String);
    let point_ty = NativeRoot::<Point>::ty();
    let mut read_contract = native_decl(read.clone(), [("self", point_ty.clone())], int.clone());
    read_contract.function.method_policy.receiver_access = Some(ReferenceAccess::Shared);
    let provider = ExecutableModule {
        identity,
        native_declarations: vec![
            native_decl(raw_empty.clone(), [], unit.clone()),
            native_decl(raw_scalar.clone(), [("value", int.clone())], int.clone()),
            native_decl(typed_empty.clone(), [], unit),
            native_decl(typed_scalar.clone(), [("value", int.clone())], int.clone()),
            native_decl(owned.clone(), [("value", string)], int),
            native_decl(point.clone(), [], point_ty),
            read_contract,
        ],
        native_storage: vec![TypeDeclaration {
            declaration: storage.clone(),
            definition: TypeDef {
                name: "Point".into(),
                kind: TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let product = compile(
        "internal_calls.kgr",
        include_str!("fixtures/internal_calls.kgr"),
        &provider,
        include_str!("fixtures/providers/internal.kgr"),
        cancel,
    );
    let engine = HostPackage::install_with_providers(
        CompactProviders::core(cancel).unwrap(),
        slice::from_ref(&provider),
        cancel,
        |package| {
            package.bind_native(&raw_empty, callback)?;
            package.bind_native(&raw_scalar, |value: i32| {
                callback();
                value
            })?;
            package.bind_native(&typed_empty, typed::<Empty>())?;
            package.bind_native(&typed_scalar, typed::<Scalar>())?;
            package.bind_native(&owned, typed::<Owned>())?;
            package.bind_native_storage::<Point>(&storage)?;
            package.bind_native(&point, typed::<Create>())?;
            package.bind_native_loan::<Read>(&read)
        },
    )
    .unwrap()
    .0;
    engine.link(product, cancel).unwrap()
}

#[test]
fn source_free_entries_call_inferred_scalars_and_a_shared_native_payload_loan() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let mut actor = program.runtime(Default::default());
    for (name, expected) in [("raw_empty", 0), ("raw_scalar", 14), ("borrowed", 14)] {
        let entry = program.bind::<(i32,), i32>(name).unwrap();
        let previous = CALLBACKS.get();
        assert_eq!(
            actor.call_with_cancel(entry, (2,), &cancel).unwrap(),
            expected
        );
        assert_eq!(CALLBACKS.get() - previous, 2);
    }

    // Each invocation constructs one Point. Taking more loans on that same
    // Point must not allocate a root per iteration.
    let borrowed = program.bind::<(i32,), i32>("borrowed").unwrap();
    let mut cost = |count| {
        let before = CALLBACKS.get();
        let (counts, _) = measured(|| {
            assert_eq!(
                actor.call_with_cancel(borrowed, (count,), &cancel).unwrap(),
                7 * count
            );
        });
        assert_eq!(CALLBACKS.get() - before, count as usize);
        counts
    };
    assert_eq!(cost(64), cost(0));
}

#[test]
#[ignore = "manual internal-call baseline; prepare outside timing; run release serially"]
fn internal_script_and_native_calls() {
    let cancel = CancellationToken::default();
    let preparation = Instant::now();
    let program = program(&cancel);
    println!(
        "internal preparation ns={}",
        preparation.elapsed().as_nanos()
    );
    let mut actor = program.runtime(Default::default());
    const CALLS: i32 = 10_000;
    for (name, value, callbacks) in [
        ("script", 7, 0),
        ("raw_empty", 0, 1),
        ("raw_scalar", 7, 1),
        ("typed_empty", 0, 1),
        ("typed_scalar", 7, 1),
        ("borrowed", 7, 1),
        ("owned", 7, 1),
    ] {
        let binding = Instant::now();
        let function = program.bind::<(i32,), i32>(name).unwrap();
        println!(
            "internal case={name} binding_ns={}",
            binding.elapsed().as_nanos()
        );
        let mut call = |calls| {
            let before = CALLBACKS.get();
            assert_eq!(
                black_box(actor.call_with_cancel(function, (calls,), &cancel).unwrap()),
                value * calls
            );
            assert_eq!(CALLBACKS.get() - before, (callbacks * calls) as usize);
        };
        for sample in 0..14 {
            let start = Instant::now();
            call(CALLS);
            let elapsed = start.elapsed().as_nanos();
            if sample >= 3 {
                println!(
                    "internal case={name} sample={} calls={CALLS} ns={elapsed}",
                    sample - 3
                );
            }
        }
        for calls in [0, 1, CALLS] {
            let (allocations, _) = measured(|| call(calls));
            println!("internal case={name} calls={calls} allocations={allocations:?}");
        }
    }
}
