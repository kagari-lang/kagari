use crate::portable;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{admission::CheckedCompilation, program::lower_program_with_demands},
};
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_sema::db::SemanticDb;
use kagari_source::{identity::FileId, source_database::SourceSnapshot};

pub(super) fn compile_compact(
    source: SourceSnapshot,
    root: FileId,
    standard: bool,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let evidence = if standard {
        portable::evidence(cancel).unwrap()
    } else {
        &[]
    };
    compile_compact_with_providers(source, root, evidence.iter(), cancel)
}

pub(super) fn compile_compact_with_providers<'a>(
    source: SourceSnapshot,
    root: FileId,
    evidence: impl Iterator<Item = &'a ExecutableModule>,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let snapshot = SemanticDb::default().snapshot(source, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let selected: Vec<_> = evidence
        .filter(|record| checked.dependencies(&record.identity).is_some())
        .map(|record| (&record.identity, record))
        .collect();
    let input =
        CheckedCompilation::from_program_with_provider_evidence(&checked, &selected, cancel)
            .unwrap();
    let mir = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    let program = compact_emit::emit(&mir, cancel).unwrap();
    VerifiedCompactProgram::new(program, cancel).unwrap()
}

pub(super) fn cold_compact_artifact(
    program: VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let bytes = CompactArtifact::from_verified(program, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    verify_stripped_compact(&bytes, cancel)
}

pub(super) fn verify_stripped_compact(
    bytes: &[u8],
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let (program, source) = CompactArtifact::from_bytes(bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    program
}
