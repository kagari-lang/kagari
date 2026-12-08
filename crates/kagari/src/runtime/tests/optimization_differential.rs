//! MC02 differential checks through source lowering, KBC admission and the interpreter.
use crate::{
    BytecodeArtifact,
    context::{ExecutionContext, JitPolicy},
    engine::{EngineConfig, KagariEngine, source::LegacyArtifactOptions},
    program::Program,
};
use kagari_base::span::Span;
use kagari_exec::updates::BodyClassification;
use kagari_mir::passes::OptLevel;
use kagari_runtime::{
    error::{RuntimeErrorKind, reason::ErrorReason},
    module::entry::ProgramEntry,
    native::function_handle::Function,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    arithmetic::ArithmeticError,
    scalar::{BuiltinType, error::ScalarError},
    ty::Ty,
};

const LEVELS: [OptLevel; 2] = [OptLevel::None, OptLevel::Release];

fn compile_artifact(
    engine: &KagariEngine,
    file: &str,
    source: &str,
    level: OptLevel,
) -> BytecodeArtifact {
    let mut options = LegacyArtifactOptions::default();
    options.lowering.optimization.level = level;
    let artifact = engine
        .compile_to_artifact(SourceFile::new(file, source), options)
        .unwrap_or_else(|error| panic!("{level:?} compilation of {file}: {error:?}"));
    let decoded = BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    assert!(decoded.source.is_none());
    decoded
}

fn verify_artifact(artifact: BytecodeArtifact, level: OptLevel) -> Program {
    Program::from_artifact(artifact, &Default::default(), &Default::default())
        .unwrap_or_else(|error| panic!("{level:?} artifact admission: {error:?}"))
}

fn interpreter_context() -> ExecutionContext {
    ExecutionContext {
        jit_policy: JitPolicy::Disabled,
        ..Default::default()
    }
}

#[test]
fn direct_constructor_projections_elide_managed_allocations() {
    let source =
        include_str!("../../../tests/fixtures/optimization_differential/direct_projections.kgr");
    let mut config = EngineConfig::default();
    config.default_runtime.gc.collection_threshold = None;
    let engine = KagariEngine::new(config);
    let context = interpreter_context();
    for (level, allocations) in [(OptLevel::None, 1), (OptLevel::Release, 0)] {
        let artifact = compile_artifact(&engine, "direct-projections.kgr", source, level);
        let program = verify_artifact(artifact, level);
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime.load_program(&program, Default::default()).unwrap();

        for (entry, expected) in [
            ("project_some", 41),
            ("project_ok", 42),
            ("project_pair", 40),
        ] {
            // With no collection, the object delta counts allocations even when
            // the projected aggregate is no longer reachable after the call.
            let before = runtime.gc_stats();
            let actual: i32 = runtime
                .execute_typed(&loaded, ProgramEntry::Export(entry), (40_i32,), &context)
                .unwrap_or_else(|error| panic!("{level:?} {entry}: {error:?}"));
            let after = runtime.gc_stats();
            assert_eq!(actual, expected, "{level:?} {entry}");
            assert_eq!(
                after.completed_cycles, before.completed_cycles,
                "{level:?} {entry}"
            );
            assert_eq!(
                after.objects,
                before.objects + allocations,
                "{level:?} {entry}"
            );
            if allocations == 0 {
                assert_eq!(
                    after.allocation_growth_bytes, before.allocation_growth_bytes,
                    "{level:?} {entry}"
                );
            } else {
                assert!(
                    after.allocation_growth_bytes > before.allocation_growth_bytes,
                    "{level:?} {entry}"
                );
            }
        }
    }
}

#[test]
fn retained_closure_calls_the_current_private_helper_after_reload() {
    const FILE: &str = "private-helper.kgr";
    let v1 =
        include_str!("../../../tests/fixtures/optimization_differential/private_helper_v1.kgr");
    let v2 =
        include_str!("../../../tests/fixtures/optimization_differential/private_helper_v2.kgr");
    let engine = KagariEngine::default();
    let context = interpreter_context();
    for level in LEVELS {
        let first = verify_artifact(compile_artifact(&engine, FILE, v1, level), level);
        let second = verify_artifact(compile_artifact(&engine, FILE, v2, level), level);
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime.load_program(&first, Default::default()).unwrap();
        let factory = runtime
            .bind_function::<(), Function<(), i32>>(&loaded.root(), "factory")
            .unwrap();
        let retained = runtime.call(&factory, ()).unwrap();
        assert_eq!(runtime.call(&retained, ()).unwrap(), 101, "{level:?} v1");

        let replacement = runtime
            .program(&loaded)
            .unwrap()
            .prepare_replacement(&second, &Default::default())
            .unwrap_or_else(|error| panic!("{level:?} replacement preparation: {error:?}"));
        runtime
            .replace_program(&loaded, &replacement, Default::default())
            .unwrap_or_else(|error| panic!("{level:?} replacement publication: {error:?}"));
        runtime.collect_garbage().unwrap();

        // The hundreds identify the closure body; the units identify the helper.
        let fresh = runtime.call(&factory, ()).unwrap();
        assert_eq!(
            runtime.call(&retained, ()).unwrap(),
            102,
            "{level:?} retained"
        );
        assert_eq!(runtime.call(&fresh, ()).unwrap(), 202, "{level:?} fresh");
    }
}

#[test]
fn diamond_join_observes_a_write_through_a_mutable_alias() {
    let source =
        include_str!("../../../tests/fixtures/optimization_differential/diamond_alias.kgr");
    let engine = KagariEngine::default();
    let context = interpreter_context();
    for level in LEVELS {
        let artifact = compile_artifact(&engine, "diamond-alias.kgr", source, level);
        let program = verify_artifact(artifact, level);
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime.load_program(&program, Default::default()).unwrap();
        // Thousands encode the pre-branch read, the next two digits encode the
        // post-join read, and the units identify the branch taken.
        for (entry, expected) in [("with_write", 7421), ("without_write", 7072)] {
            let report = runtime
                .execute(&loaded, ProgramEntry::Export(entry), &[], &context)
                .unwrap();
            assert_eq!(
                report.return_value.as_i32(),
                Some(expected),
                "{level:?} {entry}"
            );
        }
    }
}

#[test]
fn checked_overflow_keeps_its_reason_span_and_preceding_write() {
    const FILE: &str = "checked-overflow.kgr";
    // Statement lowering assigns the enclosing statement's span to this checked op.
    const TRAPPING_STATEMENT: &str = "val result = 2147483647 + 1;";
    let source =
        include_str!("../../../tests/fixtures/optimization_differential/checked_overflow.kgr");
    let start = source.find(TRAPPING_STATEMENT).unwrap();
    let expected_span = Span::new(start, start + TRAPPING_STATEMENT.len());
    let engine = KagariEngine::default();
    let context = interpreter_context();
    for level in LEVELS {
        let artifact = compile_artifact(&engine, FILE, source, level);
        let program = verify_artifact(artifact, level);
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime.load_program(&program, Default::default()).unwrap();
        let error = runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap, "{level:?}");
        assert_eq!(
            error.reason(),
            &ErrorReason::Scalar(ScalarError::from(ArithmeticError::Overflow)),
            "{level:?}"
        );
        let origin = &error.trace().unwrap().frames[0];
        assert_eq!(origin.function_name, "main", "{level:?}");
        assert!(origin.source_uri.ends_with(FILE), "{level:?}: {origin:?}");
        assert_eq!(origin.source_span, Some(expected_span), "{level:?}");

        // A second entry into the same installation observes only the completed write.
        let report = runtime
            .execute(&loaded, ProgramEntry::Export("effect"), &[], &context)
            .unwrap();
        assert_eq!(report.return_value.as_i32(), Some(1), "{level:?}");
    }
}

#[test]
fn dead_capturing_closure_keeps_frozen_evidence_in_a_runnable_artifact() {
    let source = include_str!("../../../tests/fixtures/optimization_differential/dead_capture.kgr");
    let engine = KagariEngine::default();
    let context = interpreter_context();
    for level in LEVELS {
        let artifact = compile_artifact(&engine, "dead-capture.kgr", source, level);
        let root = &artifact.program.modules[artifact.program.root.index()].identity;
        let captures: Vec<_> = artifact
            .program
            .update_evidence
            .bodies
            .iter()
            .filter_map(|body| match &body.classification {
                BodyClassification::Closure(parent)
                    if parent.declaration.module() == root
                        && parent.declaration.name() == Some("answer") =>
                {
                    Some(body.captures.as_slice())
                }
                _ => None,
            })
            .collect();
        assert_eq!(captures, [&[Ty::builtin(BuiltinType::I32)]], "{level:?}");
        let program = verify_artifact(artifact, level);
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime.load_program(&program, Default::default()).unwrap();
        let report = runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap();
        assert_eq!(report.return_value.as_i32(), Some(42), "{level:?}");
    }
}
