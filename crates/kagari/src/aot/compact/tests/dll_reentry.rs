use super::{AotBackend, AotBuild, AotPolicy, TestDirectory};
use crate::{aot::AotBundle, engine::source};

#[path = "../../../../tests/support/llvm_reentry.rs"]
mod reentry;

#[test]
#[ignore = "requires Windows x64 and LLVM 23.x"]
fn static_llvm_package_nested_host_reentry_and_stack_exhaustion() {
    let dir = TestDirectory::new();
    reentry::exercise(|engine, artifact, cancel| {
        let path = dir.0.join("bundle");
        AotBuild::prepare(artifact, AotBackend::Llvm, cancel)
            .unwrap()
            .unwrap()
            .publish(&path, cancel)
            .unwrap();
        // SAFETY: this test built the immutable fixture in its own directory.
        unsafe { AotBundle::load(&path, cancel) }
            .unwrap()
            .link(engine, AotPolicy::AllowFallback, cancel)
            .unwrap()
    });
}
