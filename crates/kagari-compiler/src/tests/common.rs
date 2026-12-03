use crate::tests::standard::{self, ProviderEvidence};
use crate::{
    bytecode::lower_program_to_bytecode,
    source::{
        lower::{MirLoweringError, instances::MirLoweringOptions},
        program::{SourceProgramError, lower_program_to_mir},
    },
};
use kagari_bytecode::program::{BytecodeProgram, identity, updates as bytecode_updates};
use kagari_common::identity::{
    ModuleIdentity,
    definition::{DefinitionId as DeclarationName, DefinitionSegment},
    map::DefinitionContext,
    metadata::DefinitionMetadata,
    scoped::RemapDefinitions,
    table::DefinitionId,
};
use kagari_hir::{
    analysis::AnalysisDatabase, compile_input::program::CheckedCompilation, program::CheckedProgram,
};
use kagari_mir::{
    function::MirModule,
    program::{VerifiedMirProgram, updates as mir_updates, verify_program},
    verify::{MirVerificationError, VerifiedMirModule, verify_mir},
};
use kagari_source::source_database::{SourceDatabase, SourceLayer, SourceSnapshot};

pub fn program_ok(text: &str) -> CheckedProgram {
    checked_source(text, standard::capture)
}

pub fn program_ok_with_io(text: &str) -> CheckedProgram {
    checked_source(text, standard::capture_with_io)
}

fn checked_source(
    text: &str,
    capture: impl FnOnce(SourceSnapshot) -> SourceSnapshot,
) -> CheckedProgram {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("test.kg", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = AnalysisDatabase::default()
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
            let owner = &record.records().identity;
            program.dependencies(owner)?;
            Some((owner, record))
        })
        .chain(
            providers
                .iter()
                .map(|record| (&record.records().identity, record)),
        )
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
        lower_program_to_mir(&compilation(program), options).map_err(|error| match error {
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
    lower_program_to_mir(&compilation(checked), &Default::default())
        .expect("program IR lowering should succeed")
}

pub fn bytecode_ok(text: &str) -> DefinitionMetadata<BytecodeProgram> {
    bytecode_from_mir(&mir_ok(text))
}

pub fn bytecode_ok_with_io(text: &str) -> DefinitionMetadata<BytecodeProgram> {
    bytecode_from_mir(&mir_ok_with_io(text))
}

fn bytecode_from_mir(mir: &VerifiedMirProgram) -> DefinitionMetadata<BytecodeProgram> {
    lower_program_to_bytecode(mir, &Default::default())
        .map(|program| program.into_unverified())
        .expect("program bytecode lowering should succeed")
}

/// Module transformation tests revalidate the edited root within its original
/// checked dependency closure, including cross-module contracts and native proofs.
pub fn bytecode_with_edited_root(
    checked: &CheckedProgram,
    edited: &VerifiedMirModule,
) -> DefinitionMetadata<BytecodeProgram> {
    let original = lower_program_to_mir(&compilation(checked), &Default::default())
        .expect("program MIR lowering should succeed");
    assert_eq!(original.root(), &edited.identity);
    let root = original.root().clone();
    let context = DefinitionContext::new().unwrap();
    let mut members = original
        .into_unverified()
        .import_into(&context, &Default::default())
        .unwrap()
        .into_records();
    let slot = members
        .modules
        .iter()
        .position(|member| member.identity == root)
        .unwrap();
    members.modules[slot] = edited
        .clone()
        .into_unverified()
        .import_into(&context, &Default::default())
        .unwrap()
        .into_records();
    members.update_evidence = mir_updates::refresh(
        &members.modules,
        &members.update_evidence,
        &context.snapshot(),
        &Default::default(),
    )
    .expect("edited executable evidence should project");
    let verified = verify_program(members, &context, &Default::default())
        .expect("edited program should verify");
    bytecode_from_mir(&verified)
}

/// Adopt editable fixture records into the context retained by the calling test.
/// This preserves reference validation; the test still invokes the real verifier.
pub fn adopt<T: RemapDefinitions>(
    context: &DefinitionContext,
    metadata: DefinitionMetadata<T>,
) -> T {
    metadata
        .import_into(context, &Default::default())
        .unwrap()
        .into_records()
}

/// Build a deliberately altered authoring identity for verifier rejection fixtures.
/// Only the selected reference changes; the semantic record still stores an ID.
pub fn edit_definition(
    context: &DefinitionContext,
    id: &mut DefinitionId,
    edit: impl FnOnce(&mut ModuleIdentity, &mut Vec<DefinitionSegment<'_>>),
) {
    let table = context.snapshot();
    let view = table.resolve(*id).unwrap();
    let mut module = view.module().clone();
    let mut segments = view.segments().collect();
    edit(&mut module, &mut segments);
    let name = DeclarationName::from_segments(module, segments).unwrap();
    *id = context.intern(&name).unwrap();
}

/// Register the implicit ABI names needed by source-free bytecode verification.
pub fn adopt_bytecode(
    context: &DefinitionContext,
    metadata: DefinitionMetadata<BytecodeProgram>,
) -> BytecodeProgram {
    let program = adopt(context, metadata);
    identity::collect(
        &program.modules.iter().collect::<Vec<_>>(),
        context,
        &Default::default(),
    )
    .unwrap();
    program
}

/// Project deliberate executable edits before testing an independent boundary.
pub fn project_bytecode(context: &DefinitionContext, program: &mut BytecodeProgram) {
    program.update_evidence = bytecode_updates::project(
        &program.modules,
        &program.update_evidence,
        &context.snapshot(),
        &Default::default(),
    )
    .expect("edited fixture evidence");
}

/// Recheck an edited MIR fixture with its retained definition scope.
pub fn verify_edited(
    context: &DefinitionContext,
    module: MirModule,
) -> Result<VerifiedMirModule, MirVerificationError> {
    let metadata =
        DefinitionMetadata::checked(context.snapshot(), module, &Default::default()).unwrap();
    verify_mir(metadata, &Default::default())
}
