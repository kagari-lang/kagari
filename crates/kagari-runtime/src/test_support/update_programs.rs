//! Source/artifact preparation for runtime update and current-call contracts.
use crate::{
    Runtime,
    module::{ExecutableModule, InstalledProgram, VerifiedProgram},
    reload::{
        ReloadValidationError, validate_reload_artifact_candidate, validate_reload_candidate,
    },
    test_support::{bytecode::load_bytecode, native::program::ProgramFixture},
};
use kagari_bytecode::{
    artifact::KbcArtifact,
    module::BytecodeModule,
    program::{BytecodeProgram, ModuleRef},
};

use kagari_compiler::{
    bytecode::lower_program_to_bytecode,
    source::{
        admission::CheckedCompilation,
        program::{lower_program_to_mir, lower_program_to_mir_with_demands},
    },
};
use kagari_sema::analysis::AnalysisDatabase;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

pub(crate) fn source_code(text: &str) -> VerifiedProgram {
    VerifiedProgram::new(bytecode(text, None), &Default::default()).unwrap()
}

pub(crate) fn bytecode(text: &str, baseline: Option<&ExecutableModule>) -> BytecodeProgram {
    let mut source = SourceDatabase::default();
    let root = source
        .set("exports.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let checked = AnalysisDatabase::default()
        .snapshot(source.snapshot(), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap();
    let mir = match baseline {
        None => lower_program_to_mir(
            &CheckedCompilation::from_program(&checked, &Default::default()).unwrap(),
            &Default::default(),
        ),
        Some(baseline) => {
            let retained = baseline.retained_demands();
            lower_program_to_mir_with_demands(
                &CheckedCompilation::from_program(&checked, &Default::default()).unwrap(),
                &Default::default(),
                retained.metadata(),
                retained.implementation_headers(),
            )
        }
    }
    .unwrap();
    lower_program_to_bytecode(&mir, &Default::default())
        .unwrap()
        .into_unverified()
}

pub(crate) fn source_free_reload_results(
    loaded: &ExecutableModule,
    source: &str,
) -> [Result<(), ReloadValidationError>; 2] {
    source_free_program_results(loaded, bytecode(source, None))
}

pub(crate) fn source_free_artifact(input: BytecodeProgram) -> KbcArtifact {
    let artifact =
        KbcArtifact::from_program(input, Default::default(), &Default::default()).unwrap();
    KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap()
}

pub(crate) fn source_free_program_results(
    loaded: &ExecutableModule,
    input: BytecodeProgram,
) -> [Result<(), ReloadValidationError>; 2] {
    let artifact = source_free_artifact(input.clone());
    let cancel = Default::default();
    let raw = validate_reload_candidate(loaded, input, Some(loaded), &cancel);
    let decoded = validate_reload_artifact_candidate(
        loaded,
        artifact,
        &Default::default(),
        Some(loaded),
        &cancel,
    );
    [raw.map(|_| ()), decoded.map(|_| ())]
}

pub(crate) fn load_empty(runtime: &mut Runtime, name: &str) -> InstalledProgram {
    load_bytecode(
        runtime,
        name,
        ProgramFixture {
            exports: Default::default(),
            root: ModuleRef::new(0),
            modules: vec![BytecodeModule {
                ..Default::default()
            }],
        }
        .build(),
    )
    .unwrap()
}
