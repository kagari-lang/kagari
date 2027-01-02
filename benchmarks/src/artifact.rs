//! Shared Kagari setup and checked artifact execution for benchmarks.
use kagari::engine::source::{self, ArtifactOptions, CheckedModule, SourceSession};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_runtime::compact::{Engine, Runtime};
use kagari_source::source::SourceFile;
use kagari_stdlib::io;

pub(crate) fn unused_output() -> io::OutputBindings {
    io::bindings(|_, _| panic!("benchmark does not produce script output"))
}

pub(crate) fn benchmark_sdk() -> (SourceSession, Engine) {
    source::standard(unused_output(), None, &CancellationToken::default())
        .expect("checked standard library installation")
}

pub(crate) fn compile_artifact(
    source: &SourceSession,
    file: SourceFile,
    overflow_checks: bool,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let checked = source.compile_source(file).expect("Kagari compilation");
    export(&checked, overflow_checks, cancel)
}

pub(crate) fn export(
    checked: &CheckedModule,
    overflow_checks: bool,
    cancel: &CancellationToken,
) -> Vec<u8> {
    source::export(
        checked,
        ArtifactOptions::default().with_overflow_checks(overflow_checks),
    )
    .expect("Kagari artifact")
    .to_bytes(cancel)
    .expect("Kagari artifact encoding")
}

pub(crate) fn verify_artifact(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (program, _) = CompactArtifact::from_bytes(bytes, cancel)
        .expect("Compact artifact verification")
        .into_parts();
    program
}

pub(crate) fn run_entry(runtime: &mut Runtime, cancel: &CancellationToken) -> i32 {
    runtime
        .run_entry_with_cancel(cancel)
        .expect("Kagari execution")
        .scalar::<i32>()
        .expect("i32 benchmark result")
}
