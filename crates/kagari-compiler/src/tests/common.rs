use crate::tests::standard::{self, ProviderEvidence};
use crate::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation,
        lower::{MirLoweringError, instances::MirLoweringOptions},
        program::{SourceProgramError, lower_program},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::{DefinitionId, DefinitionSegment},
    },
};
use kagari_bytecode::{
    artifact::CompactArtifact, program::CompactProgram, verify::VerifiedCompactProgram,
};
use kagari_mir::{
    function::MirModule,
    program::{VerifiedMirProgram, updates as mir_updates, verify_program},
    verify::{MirVerificationError, VerifiedMirModule, verify_mir},
};
use kagari_sema::{
    db::{SemanticDb, persistence::BodySession},
    program::CheckedProgram,
};
use kagari_source::source_database::{SourceDatabase, SourceLayer, SourceSnapshot};
use std::convert::identity;

pub(crate) fn body_session(
    program: &CheckedCompilation<'_>,
    cancel: &CancellationToken,
) -> BodySession {
    BodySession::new(
        [1; 32],
        program.root().package().clone(),
        program
            .modules()
            .iter()
            .map(|m| m.source().module_identity().package().clone())
            .collect(),
        [],
        Default::default(),
        cancel,
    )
    .unwrap()
}

pub fn program_ok(text: &str) -> CheckedProgram {
    checked_source(text, standard::capture)
}

pub fn program_ok_with_io(text: &str) -> CheckedProgram {
    checked_source(text, standard::capture_with_io)
}

/// Fixtures with no library imports do not need bundled provider images.
pub(crate) fn bare_program(text: &str) -> CheckedProgram {
    checked_source(text, identity)
}

pub(crate) fn bare_compilation(program: &CheckedProgram) -> CheckedCompilation<'_> {
    CheckedCompilation::from_core_image_source(program, &[], &Default::default()).unwrap()
}

fn checked_source(
    text: &str,
    capture: impl FnOnce(SourceSnapshot) -> SourceSnapshot,
) -> CheckedProgram {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("test.kg", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(capture(sources.snapshot()), &Default::default())
        .expect("analysis snapshot should succeed");
    snapshot
        .check_program(root, &Default::default())
        .expect("program analysis should succeed")
}

/// Admit exactly the dependency closure analyzed by a test fixture.
pub fn compilation(program: &CheckedProgram) -> CheckedCompilation<'_> {
    compilation_with(program, &[])
}

pub fn compilation_with<'a>(
    program: &'a CheckedProgram,
    providers: &[ProviderEvidence],
) -> CheckedCompilation<'a> {
    let evidence = standard::evidence()
        .iter()
        .filter_map(|record| {
            let owner = &record.identity;
            program.dependencies(owner)?;
            Some((owner, record))
        })
        .chain(providers.iter().map(|record| (&record.identity, record)))
        .collect::<Vec<_>>();
    CheckedCompilation::from_program_with_provider_evidence(program, &evidence, &Default::default())
        .unwrap()
}

/// Extract a verified root for MIR mutation/assertion tests after compiling its closure.
pub fn lower_root(
    program: &CheckedProgram,
    options: &MirLoweringOptions,
) -> Result<VerifiedMirModule, MirLoweringError> {
    options
        .cancel
        .check()
        .map_err(|_| MirLoweringError::Cancelled)?;
    let compiled = lower_program(&compilation(program), options).map_err(|error| match error {
        SourceProgramError::Lowering { error, .. } => error,
        error => panic!("program verification failed: {error:?}"),
    })?;
    Ok(compiled
        .modules()
        .iter()
        .find(|module| &module.identity == compiled.root())
        .unwrap()
        .clone())
}

pub fn mir_ok(text: &str) -> VerifiedMirProgram {
    mir_from_checked(&program_ok(text))
}

pub fn mir_ok_with_io(text: &str) -> VerifiedMirProgram {
    mir_from_checked(&program_ok_with_io(text))
}

fn mir_from_checked(checked: &CheckedProgram) -> VerifiedMirProgram {
    lower_program(&compilation(checked), &Default::default())
        .expect("program IR lowering should succeed")
}

pub(crate) fn compact_ok(text: &str) -> CompactProgram {
    compact_from_mir(&mir_ok(text))
}

pub(crate) fn compact_from_mir(program: &VerifiedMirProgram) -> CompactProgram {
    compact_emit::emit(program, &Default::default()).expect("Compact emission")
}

/// Decode and independently verify a stripped product.
pub(crate) fn source_free_compact(
    mir: &VerifiedMirProgram,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    source_free_product(compact_emit::emit(mir, cancel).unwrap(), cancel)
}

pub(crate) fn source_free_product(
    emitted: CompactProgram,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let verified = VerifiedCompactProgram::new(emitted, cancel).unwrap();
    let files = CompactArtifact::from_verified(verified, cancel)
        .unwrap()
        .to_packages(cancel)
        .unwrap();
    let (root, companions) = files.split_first().unwrap();
    let dependencies: Vec<_> = companions.iter().map(|p| p.bytes.as_slice()).collect();
    let (verified, attachment) =
        CompactArtifact::from_bytes_with_dependencies(&root.bytes, &dependencies, cancel)
            .unwrap()
            .into_parts();
    assert!(attachment.is_none());
    verified
}

/// Module transformation tests revalidate the edited root within its original
/// checked dependency closure, including cross-module contracts and native proofs.
pub(crate) fn compact_with_edited_root(
    checked: &CheckedProgram,
    edited: &VerifiedMirModule,
) -> CompactProgram {
    let mir = mir_with_edited_root(checked, edited);
    source_free_compact(&mir, &Default::default())
        .into_parts()
        .program
}

pub(crate) fn mir_with_edited_root(
    checked: &CheckedProgram,
    edited: &VerifiedMirModule,
) -> VerifiedMirProgram {
    let original = lower_program(&compilation(checked), &Default::default())
        .expect("program MIR lowering should succeed");
    assert_eq!(original.root(), &edited.identity);
    let root = original.root().clone();
    let mut members = original.into_unverified(&Default::default()).unwrap();
    let slot = members
        .modules
        .iter()
        .position(|member| member.identity == root)
        .unwrap();
    members.modules[slot] = edited.clone().into_unverified();
    members.update_evidence = mir_updates::refresh(
        &members.modules,
        &members.update_evidence,
        &Default::default(),
    )
    .expect("edited executable evidence should project");
    verify_program(members, &Default::default()).expect("edited program should verify")
}

/// Build a deliberately altered authoring identity for verifier rejection fixtures.
/// Only the selected reference changes; the semantic record still stores an ID.
pub fn edit_definition(
    id: &mut DefinitionId,
    edit: impl FnOnce(&mut ModuleIdentity, &mut Vec<DefinitionSegment<'_>>),
) {
    let mut module = id.module().clone();
    let mut segments = id.segments().into_vec();
    edit(&mut module, &mut segments);
    *id = DefinitionId::from_segments(module, segments).unwrap();
}

/// Recheck an edited standalone MIR fixture.
pub fn verify_edited(module: MirModule) -> Result<VerifiedMirModule, MirVerificationError> {
    verify_mir(module, &Default::default())
}
