use crate::tests::standard::{self, ProviderEvidence};
use crate::{
    bytecode::lower_program_to_bytecode,
    source::{
        admission::CheckedCompilation,
        lower::{MirLoweringError, instances::MirLoweringOptions},
        program::{SourceProgramError, lower_program_with_demands},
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
    artifact::KbcArtifact,
    program::{BytecodeProgram, updates as bytecode_updates, verified::VerifiedBytecodeProgram},
};
use kagari_mir::{
    function::MirModule,
    program::{VerifiedMirProgram, updates as mir_updates, verify_program},
    verify::{MirVerificationError, VerifiedMirModule, verify_mir},
};
use kagari_sema::{db::SemanticDb, program::CheckedProgram};
use kagari_source::source_database::{SourceDatabase, SourceLayer, SourceSnapshot};
use std::convert::identity;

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

pub(crate) fn bare_bytecode(text: &str) -> BytecodeProgram {
    let program = bare_program(text);
    let mir =
        lower_program_with_demands(&bare_compilation(&program), &Default::default(), None).unwrap();
    lower_program_to_bytecode(&mir, &Default::default())
        .unwrap()
        .into_unverified()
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
    let compiled =
        lower_program_with_demands(&compilation(program), options, None).map_err(|error| {
            match error {
                SourceProgramError::Lowering { error, .. } => error,
                error => panic!("program verification failed: {error:?}"),
            }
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
    lower_program_with_demands(&compilation(checked), &Default::default(), None)
        .expect("program IR lowering should succeed")
}

pub fn bytecode_ok(text: &str) -> BytecodeProgram {
    bytecode_from_mir(&mir_ok(text))
}

pub fn bytecode_ok_with_io(text: &str) -> BytecodeProgram {
    bytecode_from_mir(&mir_ok_with_io(text))
}

fn bytecode_from_mir(mir: &VerifiedMirProgram) -> BytecodeProgram {
    lower_program_to_bytecode(mir, &Default::default())
        .map(|program| program.into_unverified())
        .expect("program bytecode lowering should succeed")
}

/// Import the bytecode with no source attachment or retained compiler input.
pub(crate) fn source_free_bytecode(
    mir: &VerifiedMirProgram,
    cancel: &CancellationToken,
) -> VerifiedBytecodeProgram {
    let code = lower_program_to_bytecode(mir, cancel).unwrap();
    let artifact = KbcArtifact::from_verified(code, Default::default(), cancel).unwrap();
    KbcArtifact::from_bytes(&artifact.to_bytes().unwrap())
        .unwrap()
        .into_verified(&Default::default(), cancel)
        .unwrap()
        .into_bytecode()
}

/// Module transformation tests revalidate the edited root within its original
/// checked dependency closure, including cross-module contracts and native proofs.
pub fn bytecode_with_edited_root(
    checked: &CheckedProgram,
    edited: &VerifiedMirModule,
) -> BytecodeProgram {
    let original = lower_program_with_demands(&compilation(checked), &Default::default(), None)
        .expect("program MIR lowering should succeed");
    assert_eq!(original.root(), &edited.identity);
    let root = original.root().clone();
    let mut members = original.into_unverified();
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
    let verified =
        verify_program(members, &Default::default()).expect("edited program should verify");
    bytecode_from_mir(&verified)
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

/// Project deliberate executable edits before testing an independent boundary.
pub fn project_bytecode(program: &mut BytecodeProgram) {
    program.update_evidence = bytecode_updates::project(
        &program.modules,
        &program.update_evidence,
        &Default::default(),
    )
    .expect("edited fixture evidence");
}

/// Recheck an edited standalone MIR fixture.
pub fn verify_edited(module: MirModule) -> Result<VerifiedMirModule, MirVerificationError> {
    verify_mir(module, &Default::default())
}
