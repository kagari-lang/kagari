//! Private, in-memory candidate generation without product publication or execution.

use super::{prepare_core, seal_image_providers, source_error};
use crate::{CompileResult, engine::source::assembly_error, error::EmbeddingError};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::compact::{
    artifact::provider,
    verify::{VerifiedCompactProgram, VerifyError},
    wire::{self, CompactCodecError},
};
use kagari_compiler::{
    bytecode::compact_emit::{self, EmitError},
    source::{
        admission::{AdmissionError, CheckedCompilation},
        program::lower_program_with_demands,
    },
};
use kagari_core_source::{add_foundation, packaged_modules};
use kagari_exec::declarations::executable::ExecutableModule;
use kagari_mir::program::VerifiedMirProgram;
use kagari_runtime::native::bundled::core_bindings;
use kagari_sema::{db::SemanticDb, program::CheckedProgram};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_std_source::{add_standard, output_modules, packaged_modules as standard_modules};
use kagari_stdlib::{io, source};
use std::collections::BTreeSet;
use thiserror::Error;

#[derive(Debug, Error)]
enum CompactBuildError {
    #[error("Compact emission: {0}")]
    Emit(#[from] EmitError),
    #[error("Compact wire: {0}")]
    Wire(#[from] CompactCodecError),
    #[error("independent Compact verification: {0}")]
    Verify(#[from] VerifyError),
}

fn verify_compact(
    mir: &VerifiedMirProgram,
    cancel: &CancellationToken,
) -> Result<VerifiedCompactProgram, CompactBuildError> {
    let emitted = compact_emit::emit(mir, cancel)?;
    let bytes = wire::encode(&emitted, cancel)?;
    Ok(VerifiedCompactProgram::new(
        wire::decode(&bytes, cancel)?,
        cancel,
    )?)
}

fn foundation_owners() -> impl Iterator<Item = &'static ModuleIdentity> {
    packaged_modules().iter().map(|file| file.module_identity())
}

fn standard_owners() -> impl Iterator<Item = &'static ModuleIdentity> {
    standard_modules()
        .iter()
        .chain(output_modules())
        .map(|file| file.module_identity())
}

struct StandardSource {
    checked: CheckedProgram,
    providers: Vec<ExecutableModule>,
}

fn prepare_standard(
    output: io::OutputBindings,
    cancel: &CancellationToken,
) -> CompileResult<StandardSource> {
    let mut database = SourceDatabase::default();
    let root = database.set(
        "memory://standard-image.kgr",
        "fn main() {}\n".into(),
        SourceLayer::Base,
    )?;
    let source = database.snapshot();
    let root_package = source
        .file(root)
        .expect("fresh synthetic root")
        .module_identity()
        .package()
        .clone();
    let mut assembly = source.assembly();
    add_foundation(&mut assembly);
    add_standard(&mut assembly, [&root_package]);
    assembly.add_files(output_modules().iter().cloned());
    let source = assembly.finish(cancel).map_err(assembly_error)?;
    let std_owners = standard_owners().collect::<BTreeSet<_>>();
    let std_adapters = source::modules()
        .into_iter()
        .chain([source::output(output)])
        .map(|module| (module.identity, module.bindings));
    let mut analysis = SemanticDb::default();
    // The existing offline sealer requires Core storage and the complete checked
    // binding cohort. Use it to seal Std against real Core source headers, then
    // discard its Core evidence: only the verified Compact handoff may supply it.
    let sealed = seal_image_providers(
        &mut analysis,
        &source,
        foundation_owners().chain(std_owners.iter().copied()),
        core_bindings().chain(std_adapters).collect(),
        cancel,
    )?;
    let providers = sealed
        .iter()
        .filter(|module| std_owners.contains(&module.identity))
        .cloned()
        .collect();
    let snapshot = analysis.snapshot(source, cancel).map_err(source_error)?;
    let checked = snapshot.check_program(root, cancel).map_err(source_error)?;
    for owner in foundation_owners().chain(std_owners.iter().copied()) {
        cancel.check().map_err(|_| EmbeddingError::Cancelled)?;
        if checked.dependencies(owner).is_none() {
            return Err(source_error(format_args!(
                "offline Std source closure omits {owner}"
            )));
        }
    }
    Ok(StandardSource { checked, providers })
}

#[test]
fn offline_core_to_std_candidate() {
    let cancel = CancellationToken::default();
    let prepared = prepare_core(&cancel).expect("offline Core sealing and MIR");
    let core =
        verify_compact(&prepared.mir, &cancel).unwrap_or_else(|error| panic!("Core: {error}"));
    let foundation = provider::project(&core, foundation_owners(), &cancel)
        .expect("offline Compact Core evidence");
    let output =
        io::bindings(|_, _, _| panic!("offline preparation must not invoke the host sink"));
    let standard =
        prepare_standard(output, &cancel).expect("offline Std sealing and source capture");
    // If admission consults the embedded image, omitting the fresh Core evidence
    // can go unnoticed because the current embedded and authored contracts agree.
    for (required, core, std) in [
        (&foundation, &[][..], standard.providers.as_slice()),
        (&standard.providers, foundation.as_slice(), &[][..]),
    ] {
        let missing = CheckedCompilation::from_image_sources(&standard.checked, core, std, &cancel)
            .err()
            .expect("neither provider cohort may be supplied implicitly");
        assert!(
            matches!(missing, AdmissionError::MissingNativeEvidence(ref id) if required.iter().any(|module| {
                module.native_declarations.iter().any(|record| &record.declaration == id)
            })),
            "expected an authored Native target from the omitted cohort: {missing:?}"
        );
    }
    let checked = CheckedCompilation::from_image_sources(
        &standard.checked,
        &foundation,
        &standard.providers,
        &cancel,
    )
    .expect("offline Std admission");
    let mir =
        lower_program_with_demands(&checked, &Default::default(), None).expect("offline Std MIR");
    let std = verify_compact(&mir, &cancel).unwrap_or_else(|error| panic!("Std: {error}"));
    let projected =
        provider::project(&std, standard_owners(), &cancel).expect("offline Compact Std evidence");
    assert_eq!(projected.len(), standard.providers.len());
    for sealed in &standard.providers {
        let actual = projected
            .iter()
            .find(|module| module.identity == sealed.identity)
            .expect("sealed Std provider owner retained");
        assert_eq!(
            actual.native_declarations.len(),
            sealed.native_declarations.len()
        );
        assert!(
            sealed
                .native_declarations
                .iter()
                .all(|record| actual.native_declarations.contains(record))
        );
        assert_eq!(actual.native_storage, sealed.native_storage);
        assert_eq!(actual.host_schemas, sealed.host_schemas);
        assert_eq!(actual.host_fields, sealed.host_fields);
    }
}
