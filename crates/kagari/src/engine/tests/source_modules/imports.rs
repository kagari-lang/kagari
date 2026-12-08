use super::*;
use crate::engine::tests::source_snapshots::standard_session;
#[cfg(feature = "native")]
use crate::program::native::legacy::NativeCompiler;
use crate::test_support::execution::prepare_source_jit;
use crate::{context::JitPolicy, program::Compilation};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_runtime::execution::{JitExecutionStatus, native::PreparedNativeEntry};
use kagari_runtime::module::entry::ProgramEntry;

#[test]
fn public_source_glob_reexports_members_through_artifacts() {
    let engine = standard_session();
    insert(
        &engine,
        "model",
        "pub struct value { pub val amount: i32 } pub fn value() -> i32 { 40 }",
    );
    insert(&engine, "facade", "pub use pkg::model::*;");
    let root = insert(
        &engine,
        "root",
        "use pkg::facade::*; use pkg::facade::value as Item; fn main() -> i32 { val item: Item = Item { amount: 2 }; value() + item.amount }",
    );
    let checked = engine
        .compile_snapshot(engine.source_snapshot(), root, &Default::default())
        .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    for (encoded, jit) in [(false, false), (true, false), (false, true)] {
        let artifact = if encoded {
            BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap()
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
        let loaded_program = if jit {
            prepare_source_jit(&engine, &checked)
        } else {
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap()
        };
        let loaded = runtime
            .load_program(loaded_program.program(), Default::default())
            .unwrap();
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
            let expected = match prepared {
                PreparedNativeEntry::Native(_) => JitExecutionStatus::Native,
                PreparedNativeEntry::Unsupported { .. } => JitExecutionStatus::InterpreterFallback,
            };
            let report = runtime
                .execute_prepared(&loaded, ProgramEntry::Main, &[], &context, &prepared)
                .unwrap();
            assert_eq!(report.jit.as_ref().unwrap().status, expected);
            report
        } else {
            runtime
                .execute(&loaded, ProgramEntry::Main, &[], &context)
                .unwrap()
        };
        assert_eq!(report.return_value.as_i32().unwrap(), 42);
    }
}

#[test]
fn parent_module_can_execute_pub_super_child_function() {
    let engine = standard_session();
    let root = insert(
        &engine,
        "root",
        "mod child { pub(super) fn value() -> i32 { 42 } } fn main() -> i32 { child::value() }",
    );
    let artifact = compile(&engine, root);
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded_program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let loaded = runtime
        .load_program(loaded_program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}

#[test]
fn imported_public_inherent_method_executes_from_source_and_artifact() {
    let engine = standard_session();
    insert(
        &engine,
        "model",
        "pub struct Counter { val value: i32 } impl Counter { pub fn read(self) -> i32 { self.value } fn hidden(self) -> i32 { 99 } } pub fn make() -> Counter { Counter { value: 42 } }",
    );
    let root = insert(
        &engine,
        "root",
        "use pkg::model::make; fn main() -> i32 { make().read() }",
    );
    let artifact = compile(&engine, root);
    for artifact in [
        artifact.clone(),
        BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap(),
    ] {
        let context = ExecutionContext::default();
        let mut runtime = engine.runtime(context.clone());
        let loaded_program =
            Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
        let loaded = runtime
            .load_program(loaded_program.program(), Default::default())
            .unwrap();
        assert_eq!(
            runtime
                .execute(&loaded, ProgramEntry::Main, &[], &context)
                .unwrap()
                .return_value
                .as_i32()
                .unwrap(),
            42
        );
    }
    let inaccessible = insert(
        &engine,
        "inaccessible",
        "use pkg::model::make; fn main() -> i32 { make().hidden() }",
    );
    let error = engine
        .compile_snapshot(engine.source_snapshot(), inaccessible, &Default::default())
        .unwrap_err();
    assert!(format!("{error:?}").contains("KG_RESOLVE_UNKNOWN_NAME"));
    let invalid_import = insert(
        &engine,
        "invalid_method_import",
        "use pkg::model::read; fn main() -> i32 { 0 }",
    );
    assert!(
        engine
            .compile_snapshot(
                engine.source_snapshot(),
                invalid_import,
                &Default::default()
            )
            .is_err()
    );
}

#[test]
fn parent_module_can_call_pub_super_inherent_method() {
    let engine = standard_session();
    let root = insert(
        &engine,
        "root",
        "mod child { pub(super) struct Data { val value: i32 } impl Data { pub(super) fn read(self) -> i32 { self.value } } pub(super) fn make() -> Data { Data { value: 42 } } } fn main() -> i32 { child::make().read() }",
    );
    let artifact = compile(&engine, root);
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded_program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let loaded = runtime
        .load_program(loaded_program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}

#[test]
fn qualified_public_module_alias_does_not_expose_private_members() {
    let engine = standard_session();
    insert(
        &engine,
        "model",
        "pub fn visible() -> i32 { 42 } fn hidden() -> i32 { 99 }",
    );
    insert(&engine, "facade", "pub use pkg::model as api;");
    let root = insert(
        &engine,
        "root",
        "use pkg::facade as f; fn main() -> i32 { f::api::visible() }",
    );
    let artifact = compile(&engine, root);
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded_program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let loaded = runtime
        .load_program(loaded_program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
    let private = insert(
        &engine,
        "private",
        "use pkg::facade as f; fn main() -> i32 { f::api::hidden() }",
    );
    assert!(
        engine
            .compile_snapshot(engine.source_snapshot(), private, &Default::default())
            .is_err()
    );
}

#[test]
fn wildcard_import_can_expose_a_public_inline_child_module() {
    let engine = standard_session();
    insert(
        &engine,
        "library",
        "pub mod child { pub fn value() -> i32 { 42 } }",
    );
    let root = insert(
        &engine,
        "root",
        "use pkg::library::*; fn main() -> i32 { child::value() }",
    );
    let artifact = compile(&engine, root);
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded_program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let loaded = runtime
        .load_program(loaded_program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}

#[test]
fn wildcard_import_follows_a_public_module_alias() {
    let engine = standard_session();
    insert(
        &engine,
        "library",
        "pub mod child { pub fn value() -> i32 { 42 } }",
    );
    insert(&engine, "facade", "pub use pkg::library::child as api;");
    insert(&engine, "relay", "pub use pkg::facade::api as exported;");
    let root = insert(
        &engine,
        "root",
        "use pkg::relay::exported::*; fn main() -> i32 { value() }",
    );
    let artifact = compile(&engine, root);
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded_program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let loaded = runtime
        .load_program(loaded_program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}

#[test]
fn wildcard_import_follows_a_public_standard_module_alias() {
    let engine = standard_session();
    insert(&engine, "facade", "pub use std::cmp;");
    let root = insert(
        &engine,
        "root",
        include_str!("../../../../tests/fixtures/embedding/source-modules/standard-glob.kgr"),
    );
    let source = engine
        .prepare_session_snapshot(&Default::default())
        .unwrap();
    let artifact = compile_snapshot(&engine, source, root);
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded_program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let loaded = runtime
        .load_program(loaded_program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}

#[test]
fn declared_external_child_module_resolves_qualified_calls() {
    let engine = standard_session();
    engine
        .bind_module(
            "mem://child",
            ModuleIdentity::new("pkg", ["root", "child"]).unwrap(),
        )
        .unwrap();
    engine
        .set_source(
            "mem://child",
            "pub fn value() -> i32 { 42 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let root = insert(
        &engine,
        "root",
        "mod child; fn main() -> i32 { child::value() }",
    );
    let artifact = compile(&engine, root);
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded_program =
        Compilation::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let loaded = runtime
        .load_program(loaded_program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}

#[test]
fn duplicate_inline_and_external_module_identity_is_rejected() {
    let engine = KagariEngine::new(Default::default());
    let root = insert(
        &engine,
        "root",
        include_str!("../../../../tests/fixtures/embedding/source-modules/inline-child.kgr"),
    );
    engine
        .compile_snapshot(engine.source_snapshot(), root, &Default::default())
        .unwrap();

    engine
        .bind_module(
            "mem://child",
            ModuleIdentity::new("pkg", ["root", "child"]).unwrap(),
        )
        .unwrap();
    engine
        .set_source(
            "mem://child",
            include_str!("../../../../tests/fixtures/embedding/source-modules/external-child.kgr")
                .into(),
            SourceLayer::Base,
        )
        .unwrap();
    let error = engine
        .compile_snapshot(engine.source_snapshot(), root, &Default::default())
        .unwrap_err();
    assert!(
        matches!(&error, EmbeddingError::Diagnostics { diagnostics }
            if diagnostics.iter().any(|diagnostic|
                diagnostic.code == "KG_RESOLVE_DUPLICATE_DECLARATION"
                    && diagnostic.message.contains("pkg::root::child"))),
        "{error:?}"
    );
}

#[test]
fn reachable_cycles_compile_without_initialization() {
    let engine = standard_session();
    let root = insert(&engine, "root", "use pkg::a; fn main() -> i32 { 7 }");
    insert(&engine, "a", "use pkg::b;");
    insert(&engine, "b", "use pkg::a;");
    let artifact = engine
        .compile_snapshot(
            engine.source_snapshot(),
            root,
            &CancellationToken::default(),
        )
        .unwrap();
    let mut user_modules: Vec<_> = artifact
        .program()
        .modules()
        .iter()
        .filter(|module| module.lowered.source.module_identity().package() == "pkg")
        .map(|module| {
            module
                .lowered
                .source
                .module_identity()
                .segments()
                .collect::<Vec<_>>()
        })
        .collect();
    user_modules.sort();
    assert_eq!(user_modules, [["a"], ["b"], ["root"]]);
    let independent = insert(&engine, "independent", "fn main() -> i32 { 42 }");
    assert!(
        engine
            .compile_snapshot(
                engine.source_snapshot(),
                independent,
                &CancellationToken::default()
            )
            .is_ok()
    );
}
