//! Run the historical enum workload on Compact with an integrated heap quota.
use kagari::engine::source::{SourceSession, export};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::{
    compact::{Limits, ManagedType, NativeRoot, NativeTarget, Program},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};
use std::marker::PhantomData;

const SOURCE_NAME: &str = "memory://enum-layout-baseline.kgr";
const INPUT: u64 = 1_024;
const SUM: u64 = INPUT * (INPUT - 1) / 2;
const HEAP: usize = 256 * 1024;

trait Element: 'static {
    fn ty() -> Ty;
}

impl Element for u64 {
    fn ty() -> Ty {
        Ty::builtin(BuiltinType::U64)
    }
}

struct Player;

impl Element for Player {
    fn ty() -> Ty {
        let root = DefinitionId::root(ModuleIdentity::single_file(SOURCE_NAME)).unwrap();
        Ty::structure(NominalTy {
            declaration: root.child(DefinitionKind::Struct, "Player", 0).unwrap(),
            arguments: vec![],
            associated_types: Default::default(),
        })
    }
}

impl Element for Option<u64> {
    fn ty() -> Ty {
        binding::option(u64::ty())
    }
}

impl Element for Result<u64, u64> {
    fn ty() -> Ty {
        binding::result(u64::ty(), u64::ty())
    }
}

struct FixtureVec<T>(PhantomData<T>);

impl<T: Element> ManagedType for FixtureVec<T> {
    const TARGET: NativeTarget = NativeTarget::new("kagari-std", &["collections"], "Vec");

    fn type_arguments() -> Vec<Ty> {
        vec![T::ty()]
    }
}

#[test]
fn historical_enum_workloads_execute_under_the_compact_heap_quota() {
    let cancel = CancellationToken::default();
    let bytes = {
        let session = SourceSession::standard(None, &cancel).unwrap();
        let source = include_str!("../fixtures/measurements/enum-layout-baseline.kgr");
        let checked = session
            .compile_source(SourceFile::new(SOURCE_NAME, source))
            .unwrap();
        export(&checked, Default::default())
            .unwrap()
            .to_bytes(&cancel)
            .unwrap()
    };
    let (product, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(product, &cancel).unwrap();
    let limits = Limits {
        max_heap_bytes: HEAP,
        ..Limits::default()
    };

    for name in [
        "scalar",
        "object_alias",
        "option_some",
        "option_none",
        "result_ok",
        "result_err_capture",
        "result_err_alias",
        "result_err_forward",
        "object_option",
        "user_enum",
        "nested_option",
    ] {
        let entry = program.bind::<(u64,), u64>(name).unwrap();
        let mut runtime = program.runtime(limits);
        for _ in 0..7 {
            assert_eq!(
                runtime.call(entry, (INPUT,), &cancel).unwrap(),
                SUM,
                "{name}"
            );
        }
    }

    assert_storage::<u64>(&program, "scalar_storage", None, limits, &cancel);
    assert_storage::<Player>(&program, "object_storage", None, limits, &cancel);
    assert_storage::<Option<u64>>(
        &program,
        "option_storage",
        Some("option_storage_sum"),
        limits,
        &cancel,
    );
    for name in ["result_storage", "error_storage"] {
        assert_storage::<Result<u64, u64>>(&program, name, None, limits, &cancel);
    }
}

fn assert_storage<T: Element>(
    program: &Program,
    name: &str,
    sum: Option<&str>,
    limits: Limits,
    cancel: &CancellationToken,
) {
    let make = program
        .bind::<(u64,), NativeRoot<FixtureVec<T>>>(name)
        .unwrap();
    let len = program
        .bind::<(NativeRoot<FixtureVec<T>>,), u64>(&format!("{name}_len"))
        .unwrap();
    let sum = sum.map(|name| {
        program
            .bind::<(NativeRoot<FixtureVec<T>>,), u64>(name)
            .unwrap()
    });
    let mut runtime = program.runtime(limits);
    let ballast = "b".repeat(192 * 1024);
    let pressure = "p".repeat(128 * 1024);
    for _ in 0..3 {
        let values = runtime.call(make, (INPUT,), cancel).unwrap();
        let ballast = runtime.root_string(&ballast, cancel).unwrap();
        let Err(error) = runtime.root_string(&pressure, cancel) else {
            panic!("both Strings fit while ballast is still rooted: {name}");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        drop(ballast);
        // This allocation needs the retired ballast to be swept while the Vec is rooted.
        drop(runtime.root_string(&pressure, cancel).unwrap());
        assert_eq!(
            runtime.call(len, (&values,), cancel).unwrap(),
            INPUT,
            "{name}"
        );
        if let Some(sum) = sum {
            assert_eq!(
                runtime.call(sum, (&values,), cancel).unwrap(),
                SUM,
                "{name}"
            );
        }
    }
}
