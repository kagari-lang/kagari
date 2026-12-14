//! Run the historical enum workload on Compact with an integrated heap quota.
use kagari::engine::source::{SourceSession, export};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::{
    compact::{Program, RuntimeLimits},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

const SOURCE_NAME: &str = "memory://enum-layout-baseline.kgr";
const INPUT: u64 = 1_024;
const SUM: u64 = INPUT * (INPUT - 1) / 2;
const HEAP: usize = 256 * 1024;

fn struct_ty(module: ModuleIdentity, name: &str, arguments: Vec<Ty>) -> Ty {
    let root = DefinitionId::root(module).unwrap();
    Ty::structure(NominalTy {
        declaration: root.child(DefinitionKind::Struct, name, 0).unwrap(),
        arguments,
        associated_types: Default::default(),
    })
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
    let limits = RuntimeLimits {
        max_heap_bytes: HEAP,
        ..RuntimeLimits::default()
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
                runtime.call_with_cancel(entry, (INPUT,), &cancel).unwrap(),
                SUM,
                "{name}"
            );
        }
    }

    let scalar = Ty::builtin(BuiltinType::U64);
    let player = struct_ty(ModuleIdentity::single_file(SOURCE_NAME), "Player", vec![]);
    let option = binding::option(scalar.clone());
    let result = binding::result(scalar.clone(), scalar.clone());
    for (name, element) in [
        ("scalar_storage", scalar),
        ("object_storage", player),
        ("option_storage", option),
        ("result_storage", result.clone()),
        ("error_storage", result),
    ] {
        assert_storage(&program, name, element, limits, &cancel);
    }
}

fn assert_storage(
    program: &Program,
    name: &str,
    element: Ty,
    limits: RuntimeLimits,
    cancel: &CancellationToken,
) {
    let module = ModuleIdentity::new("kagari-std", ["collections", "sequence", "vec"]).unwrap();
    let expected = struct_ty(module, "Vec", vec![element.clone()]);
    let args = [element];
    assert_eq!(program.public_type("Vec", &args).unwrap().ty, expected);
    let make = program.bind_struct::<(u64,)>(name, "Vec", &args).unwrap();
    let check_probe = |probe: &str| {
        let signature = program.function_metadata(probe).unwrap().signature;
        assert_eq!(signature.params.len(), 1, "{probe}");
        assert_eq!(signature.params[0].ty, expected, "{probe}");
        assert_eq!(
            signature.return_type,
            Ty::builtin(BuiltinType::U64),
            "{probe}"
        );
    };
    check_probe(&format!("{name}_len"));

    let (make, len, sum) = if name == "option_storage" {
        check_probe("option_storage_sum");
        let receiver = "RetainedOptions";
        let make = program
            .bind_struct::<(u64,)>("retained_options", receiver, &[])
            .unwrap();
        let len = program
            .bind_method::<(), u64>(receiver, &[], "len", &[])
            .unwrap();
        let sum = program
            .bind_method::<(), u64>(receiver, &[], "sum", &[])
            .unwrap();
        (make, len, Some(sum))
    } else {
        let len = program
            .bind_method::<(), u64>("Vec", &args, "len", &[])
            .unwrap();
        (make, len, None)
    };
    let mut runtime = program.runtime(limits);
    let ballast = "b".repeat(192 * 1024);
    let pressure = "p".repeat(128 * 1024);
    for _ in 0..3 {
        let values = runtime.call_struct(&make, (INPUT,), cancel).unwrap();
        let ballast = runtime.root_string(&ballast, cancel).unwrap();
        let Err(error) = runtime.root_string(&pressure, cancel) else {
            panic!("both Strings fit while ballast is still rooted: {name}");
        };
        assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
        drop(ballast);
        // This allocation needs the retired ballast to be swept while the Vec is rooted.
        drop(runtime.root_string(&pressure, cancel).unwrap());
        assert_eq!(
            runtime
                .call_method_with_cancel(&values, &len, (), cancel)
                .unwrap(),
            INPUT,
            "{name}"
        );
        if let Some(sum) = &sum {
            assert_eq!(
                runtime
                    .call_method_with_cancel(&values, sum, (), cancel)
                    .unwrap(),
                SUM,
                "{name}"
            );
        }
    }
}
