use super::providers::{bind_host, check, declaration, provider_engine};
#[cfg(feature = "native")]
use crate::program::native::legacy::NativeCompiler;
use crate::test_support::execution::prepare_source_jit;
use crate::{
    context::{ExecutionContext, JitPolicy},
    engine::source_bindings::{NativeBindings, NativeTarget},
    program::Compilation,
    runtime::LoadOptions,
};
use kagari_bytecode::artifact::KbcArtifact;
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::declarations::host::{HostCallPolicy, HostFunctionEffects, HostPassingStyle};
use kagari_runtime::execution::reentry::reenter;
use kagari_runtime::{
    host::HostError,
    module::entry::ProgramEntry,
    native::{conversion::context::ConversionContext, host},
    value::view::ValueView,
};
use std::sync::{Arc, Mutex};

#[test]
fn offline_composite_calls_preserve_shapes_and_gc_roots_across_execution_routes() {
    let decl = declaration(
        "demo",
        &[],
        include_str!("../../../../tests/fixtures/embedding/host/composite-provider.kgr"),
    );
    let mut bindings = NativeBindings::new(&decl);
    let make_policy = HostCallPolicy {
        passing: vec![],
        effects: HostFunctionEffects {
            may_allocate: true,
            may_call_host_services: true,
            may_trap: true,
            ..Default::default()
        },
    };
    let echo_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::Owned],
        effects: Default::default(),
    };
    let trace = Arc::new(Mutex::new(Vec::new()));
    let calls = trace.clone();
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "make" },
        make_policy.clone(),
        host::callback(make_policy, move |context, _| {
            calls.lock().unwrap().push("make");
            let owner = context.runtime().execution_root().unwrap();
            let payload = owner
                .bytecode
                .functions
                .iter()
                .find(|function| function.name == "payload")
                .ok_or_else(|| HostError::new("missing pinned payload entry"))?
                .id;
            let arguments = context.retain_temporaries(&[]).unwrap();
            let payload = reenter(context, &owner, payload, arguments)
                .map_err(|error| HostError::new(format!("payload construction: {error:?}")))?;
            context
                .import(&payload)
                .map_err(|error| HostError::new(error.to_string()))
        }),
    );
    let calls = trace.clone();
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "echo" },
        echo_policy.clone(),
        host::callback(echo_policy, move |context, args| {
            calls.lock().unwrap().push("echo");
            context.runtime_mut().collect_garbage().unwrap();
            Ok(args[0])
        }),
    );
    let engine = provider_engine(
        Default::default(),
        vec![bindings],
        Default::default(),
        false,
    );
    let checked = check(
        &engine,
        "demo",
        "composite.kgr",
        include_str!("../../../../tests/fixtures/embedding/host/composite-callbacks.kgr"),
    )
    .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    for (encoded, jit) in [(false, false), (true, false), (false, true)] {
        let artifact = if encoded {
            KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap()
        } else {
            artifact.clone()
        };
        let context = ExecutionContext {
            jit_policy: if jit {
                JitPolicy::Enabled
            } else {
                JitPolicy::Disabled
            },
            ..Default::default()
        };
        let mut runtime = engine.runtime(context.clone());
        trace.lock().unwrap().clear();
        let loaded_program = if jit {
            prepare_source_jit(&engine, &checked)
        } else {
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap()
        };
        let loaded = runtime
            .load_program(loaded_program.program(), LoadOptions::default())
            .unwrap();
        assert!(trace.lock().unwrap().is_empty());
        let report = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    &loaded_program,
                    ProgramEntry::Main,
                    &mut backend,
                    &context.cancellation,
                )
                .and_then(|native_code| (native_code).install(&mut runtime, &loaded))
                .unwrap();
            runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
        } else {
            runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
        }
        .unwrap();
        let retained = report.return_value;
        runtime.collect_garbage().unwrap();
        let owner = runtime.select_program(&loaded).unwrap();
        let mut cx = ConversionContext::new(&mut runtime, &owner).unwrap();
        let tuple = cx.import(&retained).unwrap();
        assert_eq!(cx.tuple_len(&tuple).unwrap(), 5);
        let array = cx.tuple_element(&tuple, 0).unwrap();
        assert_eq!(cx.array_len(&array).unwrap(), 1);
        assert_eq!(
            cx.array_element(&array, 0).unwrap().unwrap().as_i32(),
            Some(7)
        );
        let record = cx.tuple_element(&tuple, 1).unwrap();
        let ty = cx.type_for::<(String, bool)>().unwrap();
        assert_eq!(
            cx.decode_value::<(String, bool)>(&ty, &record).unwrap(),
            ("yes".to_owned(), true)
        );
        let name = cx.tuple_element(&tuple, 2).unwrap();
        let ty = cx.type_for::<String>().unwrap();
        assert_eq!(cx.decode_value::<String>(&ty, &name).unwrap(), "name");
        let option = cx.tuple_element(&tuple, 3).unwrap();
        let ty = cx.type_for::<Option<i32>>().unwrap();
        assert_eq!(
            cx.decode_value::<Option<i32>>(&ty, &option).unwrap(),
            Some(8)
        );
        let result = cx.tuple_element(&tuple, 4).unwrap();
        let ty = cx.type_for::<Result<i32, String>>().unwrap();
        assert_eq!(
            cx.decode_value::<Result<i32, String>>(&ty, &result)
                .unwrap(),
            Ok(9)
        );
        assert_eq!(*trace.lock().unwrap(), ["make", "echo"]);
    }
}

#[test]
fn offline_composite_signatures_reject_nested_source_mismatches() {
    let decl = declaration(
        "demo",
        &[],
        include_str!("../../../../tests/fixtures/embedding/host/composite-mismatch-provider.kgr"),
    );
    let mut bindings = NativeBindings::new(&decl);
    let take_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::Owned],
        effects: Default::default(),
    };
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "take" },
        take_policy.clone(),
        host::callback(take_policy, |_, _| {
            panic!("invalid source cannot invoke a host callback")
        }),
    );
    let engine = provider_engine(
        Default::default(),
        vec![bindings],
        Default::default(),
        false,
    );
    let error = check(
        &engine,
        "demo",
        "bad.kgr",
        "use demo; fn main() { demo::take(([true], true)); }",
    )
    .unwrap_err();
    assert!(format!("{error:?}").contains("KG_TYPE_ARGUMENT_TYPE_MISMATCH"));
}

#[test]
fn offline_host_parameters_supply_context_and_skip_calls_after_terminating_operands() {
    let decl = declaration(
        "demo",
        &[],
        include_str!("../../../../tests/fixtures/embedding/host/composite-context-provider.kgr"),
    );
    let mut bindings = NativeBindings::new(&decl);
    let take_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::Owned],
        effects: Default::default(),
    };
    let count = Arc::new(Mutex::new(0));
    let calls = count.clone();
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "take" },
        take_policy.clone(),
        host::callback(take_policy, move |context, args| {
            let owner = context.runtime().execution_root().unwrap();
            *calls.lock().unwrap() += 1;
            context
                .convert_value(&owner, |cx| {
                    assert_eq!(cx.array_len(&args[0])?, 0);
                    Ok(ValueView::from(42_i32))
                })
                .map_err(|error| HostError::new(error.to_string()))
        }),
    );
    let engine = provider_engine(
        Default::default(),
        vec![bindings],
        Default::default(),
        false,
    );
    for (argument, expected_calls) in [
        ("[]", 1),
        ("if true { [] } else { [] }", 1),
        ("if true { return 42; } else { return 7; }", 0),
    ] {
        let checked = check(
            &engine,
            "demo",
            "host-context.kgr",
            &format!("use demo; fn main() -> i32 {{ demo::take({argument}) }}"),
        )
        .unwrap();
        let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
        for (encoded, jit) in [(false, false), (true, false), (false, true)] {
            let artifact = if encoded {
                KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap()
            } else {
                artifact.clone()
            };
            let context = ExecutionContext {
                jit_policy: if jit {
                    JitPolicy::Enabled
                } else {
                    JitPolicy::Disabled
                },
                ..Default::default()
            };
            let mut runtime = engine.runtime(context.clone());
            *count.lock().unwrap() = 0;
            let loaded_program = if jit {
                prepare_source_jit(&engine, &checked)
            } else {
                Compilation::from_artifact(artifact, &Default::default(), &Default::default())
                    .unwrap()
            };
            let loaded = runtime
                .load_program(loaded_program.program(), LoadOptions::default())
                .unwrap();
            let report = if jit {
                let mut backend = CraneliftBackend::for_host().unwrap();
                let prepared = {
                    let native_code = NativeCompiler::default().prepare(
                        &loaded_program,
                        ProgramEntry::Main,
                        &mut backend,
                        &context.cancellation,
                    );
                    native_code.and_then(|native_code| (native_code).install(&mut runtime, &loaded))
                }
                .unwrap();
                runtime.execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
            } else {
                runtime.execute(&loaded, ProgramEntry::Main, &[], &context)
            }
            .unwrap();
            assert_eq!(report.return_value.as_i32().unwrap(), 42);
            assert_eq!(*count.lock().unwrap(), expected_calls);
        }
    }
    for argument in [
        "[true]",
        "if true { return 42; } else { false }",
        "if true { return false; } else { return 7; }",
        "[], missing",
    ] {
        assert!(
            check(
                &engine,
                "demo",
                "host-context-invalid.kgr",
                &format!("use demo; fn main() -> i32 {{ demo::take({argument}) }}")
            )
            .is_err(),
            "{argument}"
        );
    }
}
