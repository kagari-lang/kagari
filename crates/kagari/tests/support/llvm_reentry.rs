//! One Host and script oracle for retargeted LLVM and the Windows loader.
#[path = "driver.rs"]
mod driver;

use super::source;
use driver::{Driver, host_contract};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::{
    compact::{
        CompactProviders, Declared, Engine, HostCtx, HostDeclaration, HostFn, HostPackage,
        HostRoot, NativeCtx, NativeFault, NativeFn, NativeRef, Program, RuntimeLimits, TypedFunc,
        UniqueHost, gc_stress::Schedule, typed,
    },
    error::RuntimeErrorKind,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::SourceSnapshot,
};
use std::{
    num::NonZeroU64,
    panic::{AssertUnwindSafe, catch_unwind},
    slice,
    sync::Arc,
    thread,
};

struct Invoke;

type Inner = TypedFunc<(i32,), i32>;

impl HostFn for Invoke {
    type Args = (UniqueHost<Driver, Inner>, i32, i32);
    type Output = i32;

    const REENTRANT: bool = true;

    fn call<'call>(
        cx: &mut HostCtx<'_, 'call, '_>,
        (driver, mode, _): (NativeRef<'call, UniqueHost<Driver, Inner>>, i32, i32),
    ) -> Result<i32, NativeFault> {
        let inner = cx.write(&driver, |f| *f)?;
        let result = cx.reenter(inner, (mode,));
        if mode == 5 {
            assert_eq!(result?, 171);
            return Err(NativeFault::Failed("rejected after reentry"));
        }
        if mode == 3 || (mode == 2 && EXECUTION_CANCELLATION) {
            let Err(NativeFault::Execution(first)) = result else {
                panic!("expected terminal failure")
            };
            assert!(
                matches!(cx.reenter(inner, (0,)), Err(NativeFault::Execution(e)) if Arc::ptr_eq(&first,&e))
            );
            return Ok(999);
        }
        if mode == 4 {
            assert_eq!(result?, 171);
            panic!("provider panic after reentry");
        }
        result
    }
}

struct Stop;

impl NativeFn for Stop {
    type Args = ();
    type Output = i32;

    fn call(cx: &mut NativeCtx<'_, '_>, (): ()) -> Result<i32, NativeFault> {
        cx.cancel().cancel();
        Ok(0)
    }
}

pub(super) fn exercise(link: impl FnOnce(&Engine, CompactArtifact, &CancellationToken) -> Program) {
    let cancel = CancellationToken::default();
    let contract = host_contract();
    let owner = &contract.identity;
    let file = SourceFile::new(
        "memory:///reentry.kgr",
        include_str!("../fixtures/aot/reentry.kgr"),
    );
    let entry = file.id();
    let packages = PackageEnvironment::new(
        [
            (owner.package().clone(), PackageScope::default()),
            (
                file.module_identity().package().clone(),
                PackageScope {
                    dependency_aliases: [(
                        owner.package().as_str().into(),
                        owner.package().clone(),
                    )]
                    .into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let provider = SourceFile::new_in_module(
        "memory:///provider.kgr",
        include_str!("../fixtures/embedding/jit/j05-host-provider.kgr"),
        owner.clone(),
    )
    .unwrap();
    let session = source::SourceSession::core(None, &cancel)
        .unwrap()
        .with_providers(
            SourceSnapshot::single_file(Arc::new(provider)).with_packages(packages.clone()),
            vec![contract.clone()],
            &cancel,
        )
        .unwrap();
    let checked = session
        .compile_snapshot(
            SourceSnapshot::single_file(Arc::new(file)).with_packages(packages),
            entry,
            &cancel,
        )
        .unwrap();
    let bytes = source::export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let (engine, schema) = HostPackage::install_with_providers(
        CompactProviders::core(&cancel).unwrap(),
        slice::from_ref(&contract),
        &cancel,
        |p| {
            let schema = p.bind_type::<Inner>(&Driver::declaration())?;
            p.bind_host_native::<Invoke>(&contract.native_declarations[0].declaration)?;
            for native in &contract.native_declarations[1..] {
                p.bind_native(&native.declaration, typed::<Stop>())?;
            }
            Ok(schema)
        },
    )
    .unwrap();
    let program = link(
        &engine,
        CompactArtifact::from_bytes(&bytes, &cancel).unwrap(),
        &cancel,
    )
    .into_shared();
    let outer = program
        .bind::<(HostRoot<Driver, Declared>, i32, i32), i32>("outer")
        .unwrap();
    let effects = program.bind::<(), i32>("effects").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 64 * 1024,
        ..Default::default()
    });
    let registration = actor
        .register_host_as::<Driver, Inner>(&schema, program.bind("inner").unwrap())
        .unwrap();
    let root = actor.root_host(&registration).unwrap();
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    assert_eq!(actor.call(effects, ()).unwrap(), 0);
    let mut committed = 0;
    for mode in [1, 2, 3, 4, 5] {
        if mode == 2 && !EXECUTION_CANCELLATION {
            continue;
        }
        let token = CancellationToken::default();
        let result = catch_unwind(AssertUnwindSafe(|| {
            actor.call_with_cancel(outer, (&root, mode, 7), &token)
        }));
        if mode == 4 {
            assert_eq!(
                result.unwrap_err().downcast_ref::<&str>(),
                Some(&"provider panic after reentry")
            );
        } else {
            let error = result.unwrap().unwrap_err();
            let expected = match mode {
                1 => RuntimeErrorKind::ScriptTrap,
                2 => RuntimeErrorKind::Cancelled,
                5 => RuntimeErrorKind::HostCallFailure,
                _ => RuntimeErrorKind::ResourceLimitExceeded,
            };
            assert_eq!(error.kind(), expected, "{error}");
        }
        committed += 100;
        assert_eq!(actor.call(effects, ()).unwrap(), committed);
        actor.collect_idle().unwrap();
        actor.start_backend_observation();
        assert_eq!(actor.call(outer, (&root, 0, 7)).unwrap(), 181);
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!((counts.aot, counts.interpreted, counts.jit), (23, 0, 0));
        committed += 101;
        assert_eq!(actor.call(effects, ()).unwrap(), committed);
    }
    assert!(actor.gc_stress_statistics().unwrap().completed >= 18);
    thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || {
            let descend = program.bind::<(i32,), i32>("descend").unwrap();
            let mut actor = program.runtime(Default::default());
            let error = actor.call(descend, (100_000,)).unwrap_err();
            assert_eq!(error.kind(), RuntimeErrorKind::StackOverflow);
            assert!(error.to_string().contains("Native/Rust stack"), "{error}");
            assert!(actor.aot_entries() > 1);
            actor.collect_idle().unwrap();
            assert_eq!(actor.call(descend, (3,)).unwrap(), 6);
        })
        .unwrap()
        .join()
        .unwrap();
}
