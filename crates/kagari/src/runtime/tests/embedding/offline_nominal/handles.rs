use super::{
    adopt_artifact,
    schema::{NominalSchema, bind_make},
};
#[cfg(feature = "native")]
use crate::program::native::legacy::NativeCompiler;
use crate::test_support::execution::prepare_source_jit;
use crate::{
    context::{ExecutionContext, JitPolicy},
    engine::KagariEngine,
    program::Compilation,
};
use crate::{
    engine::source_bindings::NativeTarget, runtime::tests::embedding::providers::bind_host,
};
use kagari_analyzer::AnalyzerQueries;
use kagari_base::identity::DefinitionKind;
use kagari_bytecode::{artifact::KbcArtifact, program::verify_program};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    declarations::host::{HostCallPolicy, HostFunctionEffects, HostPassingStyle},
    exec_types::PublicItem,
};
use kagari_runtime::{error::RuntimeErrorKind, execution::reentry::reenter};
use kagari_runtime::{
    host::{HostObjectId, HostSchemaEpoch},
    module::entry::ProgramEntry,
    native::host,
    value::{kind::ObjectKind, view::ValueView},
};
use kagari_sema::declarations::DeclarationId;
use kagari_source::source_database::SourceLayer;
use kagari_types::ty::Ty;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI32, Ordering},
};

#[test]
fn offline_host_type_navigation_is_available_from_signature_query() {
    let schema = NominalSchema::new(
        include_str!("../../../../../tests/fixtures/embedding/host/nominal-left-provider.kgr"),
        false,
    );
    let engine = schema.engine(schema.bindings(), vec![]).unwrap();
    for (import, ty) in [
        ("use left::Item;", "Item"),
        ("use left as api;", "api::Item"),
    ] {
        let text = format!("// 中文 😀\r\n{import} fn accept(value: {ty}) -> {ty} {{ value }}");
        let type_start = text.find("value: ").unwrap() + "value: ".len();
        let annotation = type_start + ty.len() - "Item".len();
        let file = engine
            .set_source("mem://host-signature", text, SourceLayer::Base)
            .unwrap();
        let signatures = engine
            .declarations(schema.source(&engine, file), &Default::default())
            .unwrap();
        let signature = signatures.module(file).unwrap();
        let declaration = signatures
            .queries()
            .signature_definition_at(signature, annotation, &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(declaration.name, "Item");
        let DeclarationId::Definition(id) = &declaration.id else {
            panic!("common external declaration")
        };
        let target = id;
        assert_eq!(target.name().unwrap(), "Item");
        assert_eq!(target.module().package(), "left");
        assert!(
            signatures
                .queries()
                .signature_definition_at(signature, annotation - 1, &Default::default())
                .unwrap()
                .is_none()
        );
        if type_start != annotation {
            assert!(
                signatures
                    .queries()
                    .signature_definition_at(signature, type_start, &Default::default())
                    .unwrap()
                    .is_none()
            );
        }
        assert!(
            signature
                .signature_diagnostics(&Default::default())
                .unwrap()
                .is_empty()
        );
        let full = engine
            .analyze(schema.source(&engine, file), &Default::default())
            .unwrap();
        assert_eq!(
            full.queries()
                .module(file, &Default::default())
                .unwrap()
                .unwrap()
                .definition_at(annotation),
            Some(declaration)
        );
    }
}

#[test]
fn declared_methods_link_by_identity_and_evaluate_receiver_then_arguments_once() {
    let schema = NominalSchema::new(
        include_str!("../../../../../tests/fixtures/embedding/host/nominal-methods-provider.kgr"),
        false,
    );
    let trace = Arc::new(Mutex::new(Vec::new()));
    let total = Arc::new(AtomicI32::new(40));
    let prepare = || {
        let mut bindings = schema.bindings();
        bind_make(&mut bindings, trace.clone(), "receiver");
        let rhs_policy = HostCallPolicy {
            passing: vec![],
            effects: Default::default(),
        };
        let calls = trace.clone();
        bind_host(
            &mut bindings,
            NativeTarget::Function { name: "rhs" },
            rhs_policy.clone(),
            host::callback(rhs_policy, move |_, _| {
                calls.lock().unwrap().push("argument");
                Ok(ValueView::from(2))
            }),
        );
        bindings
    };
    let method_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::UniqueBorrow, HostPassingStyle::Owned],
        effects: HostFunctionEffects {
            may_mutate_host_state: true,
            may_call_host_services: true,
            may_trap: true,
            ..Default::default()
        },
    };
    let target = NativeTarget::ImplMethod {
        header: "impl Item",
        method: "add",
    };
    assert!(
        schema.engine(prepare(), vec![]).is_err(),
        "a declared member needs its binding"
    );
    let mut wrong = prepare();
    let mut wrong_policy = method_policy.clone();
    wrong_policy.passing[0] = HostPassingStyle::Owned;
    bind_host(
        &mut wrong,
        target,
        method_policy.clone(),
        host::callback(wrong_policy, |_, _| panic!("invalid member binding")),
    );
    assert!(schema.engine(wrong, vec![]).is_err());
    let calls = trace.clone();
    let state = total.clone();

    let mut bindings = prepare();
    bind_host(
        &mut bindings,
        target,
        method_policy.clone(),
        host::callback(method_policy, move |context, args| {
            calls.lock().unwrap().push("method");
            let root = context.runtime().execution_root().unwrap();
            let nested = root
                .bytecode
                .functions
                .iter()
                .find(|function| function.name == "nested")
                .unwrap()
                .id;
            let nested_args = context.retain_temporaries(&args[..1]).unwrap();
            let error = reenter(context, &root, nested, nested_args).unwrap_err();
            assert_eq!(
                error.kind(),
                RuntimeErrorKind::HostBorrowConflict,
                "the receiver's exclusive lease prevents recursive access"
            );
            let amount = args[1].as_i32().expect("checked i32");
            state.fetch_add(amount, Ordering::SeqCst);
            context.runtime_mut().collect_garbage().unwrap();
            Ok(ValueView::from(state.load(Ordering::SeqCst)))
        }),
    );
    let engine = schema.engine(bindings, vec![]).unwrap();
    let checked = schema.check(
        &engine,
        "method.kgr",
        "use left as api; fn main() -> i32 { api::make().add(api::rhs()) } pub fn nested(value: api::Item) -> i32 { value.add(0) }",
    );
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    assert!(trace.lock().unwrap().is_empty());
    let contract = artifact
        .program
        .modules
        .iter()
        .flat_map(|module| &module.native_declarations)
        .find(|entry| {
            let path = &entry.declaration;
            path.module().package() == "left"
                && path.kind() == Some(DefinitionKind::Method)
                && path.name() == Some("add")
        })
        .unwrap();
    assert_eq!(
        contract.function.host_policy.as_ref().unwrap().passing[0],
        HostPassingStyle::UniqueBorrow
    );
    for (encoded, jit) in [(false, false), (true, false), (false, true)] {
        trace.lock().unwrap().clear();
        total.store(40, Ordering::SeqCst);
        let artifact = round_trip(&artifact, encoded);
        let context = context(jit);
        let program = if jit {
            prepare_source_jit(&engine, &checked)
        } else {
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap()
        };
        assert!(
            KagariEngine::default()
                .runtime(context.clone())
                .load_program(program.program(), Default::default())
                .is_err()
        );
        assert!(trace.lock().unwrap().is_empty());
        let mut runtime = engine.runtime(context.clone());
        let ty = runtime.types().get_by_name("left::Item").unwrap().id;
        runtime
            .register_host_root(HostObjectId(7), ty, HostSchemaEpoch::new(0))
            .unwrap();
        let loaded = runtime
            .load_program(program.program(), Default::default())
            .unwrap();
        runtime.collect_garbage().unwrap();
        let roots = runtime.gc_stats().root_registrations;
        let mut backend = jit.then(|| CraneliftBackend::for_host().unwrap());
        for expected in [42, 44] {
            let result = if let Some(backend) = &mut backend {
                let prepared = {
                    let native_code = NativeCompiler::default().prepare(
                        &program,
                        ProgramEntry::Main,
                        backend,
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
            assert_eq!(result.return_value.as_i32().unwrap(), expected);
        }
        assert_eq!(
            *trace.lock().unwrap(),
            [
                "receiver", "argument", "method", "receiver", "argument", "method"
            ]
        );
        assert!(runtime.execution_root().is_none());
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots);
    }
}

#[test]
fn source_host_handles_link_offline_contracts_and_execute_across_backends() {
    let schema = NominalSchema::new(
        include_str!("../../../../../tests/fixtures/embedding/host/nominal-handles-provider.kgr"),
        false,
    );
    let trace = Arc::new(Mutex::new(Vec::new()));
    let mut bindings = schema.bindings();
    bind_make(&mut bindings, trace.clone(), "make");
    let take_policy = HostCallPolicy {
        passing: vec![HostPassingStyle::SharedBorrow],
        effects: HostFunctionEffects {
            may_allocate: true,
            ..Default::default()
        },
    };
    let calls = trace.clone();
    bind_host(
        &mut bindings,
        NativeTarget::Function { name: "take" },
        take_policy.clone(),
        host::callback(take_policy, move |context, args| {
            calls.lock().unwrap().push("take");
            assert_eq!(args[0].kind(), Some(ObjectKind::HostRoot));
            context.runtime_mut().collect_garbage().unwrap();
            Ok(ValueView::from(42))
        }),
    );
    let expected = schema.required_types();
    let engine = schema.engine(bindings, vec![]).unwrap();
    let checked = schema.check(
        &engine,
        "nominal.kgr",
        "use left::Item; use left as api; pub fn pass(value: Item) -> api::Item { value } fn id<T>(value: T) -> T { value } fn main() -> i32 { val value: Item = api::make(); api::take(pass(id(value))) }",
    );
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let artifact = adopt_artifact(artifact);
    let module = &artifact.program.modules[artifact.program.root.index()];
    assert_eq!(module.external_types.len(), expected.len());
    for schema in &expected {
        assert!(module.external_types.contains(schema));
    }
    let PublicItem::Function(pass) = &module.public_items[0] else {
        panic!("public pass")
    };
    let result = &pass.signature.return_type;
    assert_eq!(result, &Ty::host(expected[0].declaration.clone()));
    assert_eq!(semantic_representation(result), ValueType::HostHandle);
    let mut invalid = artifact.program.clone();
    invalid.modules[invalid.root.index()].external_types.clear();
    assert!(KbcArtifact::from_program(invalid, Default::default(), &Default::default()).is_err());
    for (encoded, jit) in [(false, false), (true, false), (false, true)] {
        trace.lock().unwrap().clear();
        let context = context(jit);
        let mut runtime = engine.runtime(context.clone());
        let ty = runtime.types().get_by_name("left::Item").unwrap().id;
        runtime
            .register_host_root(HostObjectId(7), ty, HostSchemaEpoch::new(0))
            .unwrap();
        let program = if jit {
            prepare_source_jit(&engine, &checked)
        } else {
            Compilation::from_artifact(
                round_trip(&artifact, encoded),
                &Default::default(),
                &Default::default(),
            )
            .unwrap()
        };
        let loaded = runtime
            .load_program(program.program(), Default::default())
            .unwrap();
        assert!(trace.lock().unwrap().is_empty());
        runtime.collect_garbage().unwrap();
        let roots = runtime.gc_stats().root_registrations;
        let report = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    &program,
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
        assert_eq!(report.return_value.as_i32().unwrap(), 42);
        assert_eq!(*trace.lock().unwrap(), ["make", "take"]);
        drop(report);
        assert!(runtime.execution_root().is_none());
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots);
    }
}

#[test]
fn annotation_only_host_dependencies_are_verified_and_linked() {
    let schema = NominalSchema::new(
        include_str!("../../../../../tests/fixtures/embedding/host/nominal-left-provider.kgr"),
        false,
    );
    let expected = schema.required_types();
    let engine = schema.engine(schema.bindings(), vec![]).unwrap();
    let artifact = schema.artifact(
        &engine,
        "annotation.kgr",
        "use left; pub fn pass(value: left::Item) -> left::Item { value } fn main() -> i32 { 7 }",
    );
    let artifact = adopt_artifact(artifact);
    let module = &artifact.program.modules[artifact.program.root.index()];
    assert!(module.native_imports.is_empty());
    assert_eq!(module.external_types.len(), expected.len());
    for schema in &expected {
        assert!(module.external_types.contains(schema));
    }
    let program =
        Compilation::from_artifact(artifact.clone(), &Default::default(), &Default::default())
            .unwrap();
    assert!(
        KagariEngine::default()
            .runtime(Default::default())
            .load_program(program.program(), Default::default())
            .is_err()
    );
    let mut runtime = engine.runtime(Default::default());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &Default::default())
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        7
    );
    let mut invalid = artifact.program.clone();
    invalid.modules[invalid.root.index()].external_types.clear();
    assert!(verify_program(&invalid, &Default::default()).is_err());
}

fn context(jit: bool) -> ExecutionContext {
    ExecutionContext {
        jit_policy: if jit {
            JitPolicy::Enabled
        } else {
            JitPolicy::Disabled
        },
        ..Default::default()
    }
}

fn round_trip(artifact: &KbcArtifact, encoded: bool) -> KbcArtifact {
    if encoded {
        KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap()
    } else {
        artifact.clone()
    }
}
