//! Core execution contracts and matched call workloads.
#[path = "support/authored.rs"]
mod authored_fixture;
mod compact_facade;
#[path = "support/compact.rs"]
mod compact_fixture;
mod core_foundation;
mod internal_calls;
mod native_allocations_counter;
mod native_scope;

use std::{hint::black_box, slice, time::Instant};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_runtime::compact::{HostPackage, NativeCtx, NativeFault, NativeFn, Runtime, typed};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    authored_fixture::{compile, function, native_decl},
    native_allocations_counter::{measured, verify_counter},
};

struct Echo;

impl NativeFn for Echo {
    type Args = (i32,);
    type Output = i32;

    fn call(_: &mut NativeCtx<'_, '_>, (value,): (i32,)) -> Result<i32, NativeFault> {
        Ok(value)
    }
}

type CallCase<'a> = (&'a str, &'a dyn Fn(&mut Runtime));

#[test]
#[ignore = "manual call performance evidence; compilation and binding are excluded"]
fn core_only_script_and_native_calls() {
    verify_counter();
    let cancel = CancellationToken::default();
    let identity = ModuleIdentity::new("example", ["core"]).unwrap();
    let echo = function(&DefinitionId::root(identity.clone()).unwrap(), "echo");
    let kind = Ty::builtin(BuiltinType::I32);
    let provider = ExecutableModule {
        identity,
        native_declarations: vec![native_decl(echo.clone(), [("value", kind.clone())], kind)],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let product = compile(
        "core.kgr",
        include_str!("fixtures/core_only_calls.kgr"),
        &provider,
        include_str!("fixtures/providers/core-echo.kgr"),
        &cancel,
    );
    let engine = HostPackage::install(slice::from_ref(&provider), &cancel, |package| {
        package.bind_native(&echo, typed::<Echo>())
    })
    .unwrap()
    .0;
    let program = engine.link(product, &cancel).unwrap();
    let mut actor = program.runtime(Default::default());
    let empty = program.bind::<(), ()>("empty").unwrap();
    let script = program.bind::<(), i32>("script").unwrap();
    let native = program.bind::<(), i32>("main").unwrap();
    let cases: [CallCase<'_>; 3] = [
        ("empty", &|actor| {
            actor.call_with_cancel(empty, (), &cancel).unwrap()
        }),
        ("script", &|actor| {
            assert_eq!(
                black_box(actor.call_with_cancel(script, (), &cancel).unwrap()),
                42
            )
        }),
        ("native", &|actor| {
            assert_eq!(
                black_box(actor.call_with_cancel(native, (), &cancel).unwrap()),
                42
            )
        }),
    ];
    const CALLS: usize = 10_000;
    for (name, call) in cases {
        for sample in 0..14 {
            let start = Instant::now();
            for _ in 0..CALLS {
                call(&mut actor);
            }
            let elapsed = start.elapsed().as_nanos();
            if sample >= 3 {
                println!(
                    "core case={name} sample={} calls={CALLS} ns={elapsed}",
                    sample - 3
                );
            }
        }
        let (counts, _) = measured(|| call(&mut actor));
        println!("core case={name} allocations={counts:?}");
    }
}
