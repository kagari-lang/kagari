//! Compile fixed Compact fixtures against independently supplied provider records.

use std::sync::Arc;

use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::evidence::Demands;
use kagari_bytecode::{
    artifact::CompactArtifact, program::CompactProgram, verify::VerifiedCompactProgram,
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_core_source::include_foundation;
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};

pub(crate) fn compile_fixture(
    file: SourceFile,
    provider: Option<&ExecutableModule>,
    extra_core: &[&str],
    cancel: &CancellationToken,
) -> CompactProgram {
    compile_fixture_with_demands(file, provider, extra_core, None, cancel)
}

pub(crate) fn compile_fixture_with_demands(
    file: SourceFile,
    provider: Option<&ExecutableModule>,
    extra_core: &[&str],
    retained: Option<&Demands>,
    cancel: &CancellationToken,
) -> CompactProgram {
    // Keep the fixture's Core subset closed under the authored protocol and
    // String imports, including Result and its conversion support.
    compile_fixture_with_foundation(
        file,
        provider,
        |module| {
            module.package().as_str() == "kagari-core"
                && module.segment(0).is_some_and(|part| {
                    matches!(
                        part,
                        "future"
                            | "array"
                            | "cmp"
                            | "fmt"
                            | "option"
                            | "default"
                            | "ops"
                            | "iter"
                            | "result"
                            | "convert"
                    ) || extra_core.contains(&part)
                })
                || module.package().as_str() == "kagari-alloc"
                    && (module.path_eq(&["string"]) || module.path_eq(&["buffer"]))
        },
        retained,
        cancel,
    )
}

pub(crate) fn compile_fixture_with_foundation(
    file: SourceFile,
    provider: Option<&ExecutableModule>,
    keep: impl Fn(&ModuleIdentity) -> bool,
    retained: Option<&Demands>,
    cancel: &CancellationToken,
) -> CompactProgram {
    let file = Arc::new(file);
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), cancel).unwrap();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (file.id() == root || keep(module)).then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap();
    // The fixture supplies its file and module identities. Keep the test
    // independent of the working directory, including under Miri isolation.
    let checked = SemanticDb::new("/runtime-fixtures")
        .unwrap()
        .snapshot(sources, cancel)
        .unwrap()
        .check_program(root, cancel)
        .unwrap();
    let evidence = provider.map(|provider| (&provider.identity, provider));
    let input = CheckedCompilation::from_program_with_provider_evidence(
        &checked,
        evidence.as_slice(),
        cancel,
    )
    .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), retained).unwrap();
    compact_emit::emit(&mir, cancel).unwrap()
}

pub(crate) fn stripped_product(
    draft: CompactProgram,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let product = VerifiedCompactProgram::new(draft, cancel).unwrap();
    let bytes = CompactArtifact::from_verified(product, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    let (product, attachment) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    product
}
