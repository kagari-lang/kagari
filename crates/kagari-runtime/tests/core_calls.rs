//! Core execution contracts and matched call workloads.
#[cfg(feature = "legacy-test-support")]
#[path = "support/authored.rs"]
mod authored_fixture;
#[cfg(feature = "legacy-test-support")]
#[path = "support/bytecode.rs"]
mod bytecode_fixture;
mod compact_facade;
#[path = "support/compact.rs"]
mod compact_fixture;
mod core_foundation;
#[cfg(feature = "legacy-test-support")]
mod internal_calls;
#[cfg(feature = "legacy-test-support")]
mod native_allocations_counter;
#[cfg(feature = "legacy-test-support")]
mod native_scope;
#[cfg(feature = "legacy-test-support")]
use crate::bytecode_fixture::load_bytecode;
#[cfg(feature = "legacy-test-support")]
use crate::native_allocations_counter::{measured, verify_counter};
#[cfg(feature = "legacy-test-support")]
use kagari_runtime::{
    Runtime,
    native::{
        binding::NativeResult, builder::ModuleBuilder, catalog::DeclarationCatalog,
        declarations::FunctionDecl, typed::NativeContext, types::Type,
    },
};

#[cfg(feature = "legacy-test-support")]
use std::{hint::black_box, time::Instant};

#[cfg(feature = "legacy-test-support")]
type CallCase<'a> = (&'a str, &'a dyn Fn(&mut Runtime));

#[cfg(feature = "legacy-test-support")]
#[test]
#[ignore = "manual call performance evidence; compilation and binding are excluded"]
fn core_only_script_and_native_calls() {
    verify_counter();
    let mut builder = ModuleBuilder::new("example::core", &DeclarationCatalog::default()).unwrap();
    let echo = builder
        .define_function(
            FunctionDecl::new("echo")
                .parameter("value", Type::i32())
                .returns(Type::i32()),
        )
        .unwrap();
    builder
        .bind(
            echo,
            |_: &mut NativeContext<'_>, (value,): (i32,)| -> NativeResult<i32> { Ok(value) },
        )
        .unwrap();
    let provider = builder.finish().unwrap();
    let bytecode = authored_fixture::compile(
        "core.kgr",
        include_str!("fixtures/core_only_calls.kgr"),
        &[(&provider, include_str!("fixtures/providers/core-echo.kgr"))],
    );
    let mut runtime = Runtime::default();
    provider.install(&mut runtime).unwrap();
    let program = load_bytecode(&mut runtime, "core", bytecode.into_unverified()).unwrap();
    let mut vm = runtime;
    let empty = vm
        .bind_function::<(), ()>(&program.root(), "empty")
        .unwrap();
    let script = vm
        .bind_function::<(), i32>(&program.root(), "script")
        .unwrap();
    let native = vm
        .bind_function::<(), i32>(&program.root(), "main")
        .unwrap();
    let cases: [CallCase<'_>; 3] = [
        ("empty", &|vm| vm.call(&empty, ()).unwrap()),
        ("script", &|vm| {
            assert_eq!(black_box(vm.call(&script, ()).unwrap()), 42)
        }),
        ("native", &|vm| {
            assert_eq!(black_box(vm.call(&native, ()).unwrap()), 42)
        }),
    ];
    const CALLS: usize = 10_000;
    for (name, call) in cases {
        for sample in 0..14 {
            let start = Instant::now();
            for _ in 0..CALLS {
                call(&mut vm);
            }
            let elapsed = start.elapsed().as_nanos();
            if sample >= 3 {
                println!(
                    "core case={name} sample={} calls={CALLS} ns={elapsed}",
                    sample - 3
                );
            }
        }
        let (counts, _) = measured(|| call(&mut vm));
        println!("core case={name} allocations={counts:?}");
    }
}
