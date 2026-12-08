//! Shared preparation for ordinary source/SDK contracts. Registration and
//! invalidation tests should build their own engine instead of using this helper.
#[cfg(feature = "native")]
use crate::program::native::legacy::NativeCompiler;

use crate::{
    BytecodeArtifact,
    context::{ExecutionContext, JitPolicy},
    engine::{
        KagariEngine,
        source::{CheckedModule, PreparationOptions},
    },
    program::Compilation,
};
use kagari_codegen_cranelift::CraneliftBackend;
use kagari_runtime::module::entry::ProgramEntry;

#[derive(Clone, Copy, Debug)]
pub enum Route {
    Source,
    Artifact,
    SourceJit,
}

pub fn assert_returns_i32(
    engine: &KagariEngine,
    checked: CheckedModule,
    routes: &[Route],
    expected: i32,
) {
    let native = routes.iter().any(|route| matches!(route, Route::SourceJit));
    let direct = routes
        .iter()
        .any(|route| matches!(route, Route::Source | Route::SourceJit))
        .then(|| {
            if native {
                prepare_source_jit(engine, &checked)
            } else {
                engine.prepare(&checked, Default::default()).unwrap()
            }
        });
    let encoded = routes
        .iter()
        .any(|route| matches!(route, Route::Artifact))
        .then(|| {
            let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
            let decoded = BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
            Compilation::from_artifact(decoded, &Default::default(), &Default::default()).unwrap()
        });
    assert_prepared_returns_i32(engine, direct.as_ref(), encoded.as_ref(), routes, expected);
}

pub fn prepare_source_jit(engine: &KagariEngine, checked: &CheckedModule) -> Compilation {
    engine
        .prepare(
            checked,
            PreparationOptions {
                retain_native_input: true,
                ..Default::default()
            },
        )
        .unwrap()
}

pub fn assert_artifact_returns_i32(
    engine: &KagariEngine,
    artifact: BytecodeArtifact,
    expected: i32,
) {
    let decoded = BytecodeArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
    let program =
        Compilation::from_artifact(decoded, &Default::default(), &Default::default()).unwrap();
    assert_prepared_returns_i32(engine, None, Some(&program), &[Route::Artifact], expected);
}

fn assert_prepared_returns_i32(
    engine: &KagariEngine,
    direct: Option<&Compilation>,
    encoded: Option<&Compilation>,
    routes: &[Route],
    expected: i32,
) {
    for route in routes {
        let program = match route {
            Route::Source | Route::SourceJit => direct.unwrap(),
            Route::Artifact => encoded.unwrap(),
        };
        let jit = matches!(route, Route::SourceJit);
        let context = ExecutionContext {
            jit_policy: if jit {
                JitPolicy::Enabled
            } else {
                JitPolicy::Disabled
            },
            ..Default::default()
        };
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime
            .load_program(program.program(), Default::default())
            .unwrap();
        runtime.collect_garbage().unwrap();
        let roots = runtime.gc_stats().root_registrations;
        let result = if jit {
            let mut backend = CraneliftBackend::for_host().unwrap();
            let prepared = NativeCompiler::default()
                .prepare(
                    program,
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
        assert_eq!(result.return_value.as_i32().unwrap(), expected, "{route:?}");
        drop(result);
        runtime.collect_garbage().unwrap();
        assert_eq!(runtime.gc_stats().root_registrations, roots, "{route:?}");
    }
}
