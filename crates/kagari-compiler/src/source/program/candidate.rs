//! Candidate-only metadata completion, optimization and independent proof coverage.

use crate::source::{
    lower::instances::MirLoweringOptions,
    program::{
        SourceProgramError,
        scheduler::FrozenProgram,
        trait_requirements,
        update_records::{self, SourceInputs},
        update_requests,
    },
};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::{
    exports::ProgramExports,
    source::manifest::SourceManifest,
    updates::{
        DemandEnvelope,
        demands::{NativeClosure, check_coverage, publication_demands, union_demands},
        limits::Budget,
    },
};
use kagari_mir::program::{VerifiedMirProgram, records::MirProgram, updates, verify_program};

pub(super) struct CandidateInputs<'a> {
    pub root: &'a ModuleIdentity,
    pub options: &'a MirLoweringOptions,
    pub sources: &'a SourceInputs,
    pub source_manifest: Option<&'a SourceManifest>,
    pub exports: &'a ProgramExports,
}

pub(super) fn build(
    frozen: FrozenProgram,
    inputs: &CandidateInputs<'_>,
) -> Result<VerifiedMirProgram, SourceProgramError> {
    #[cfg(test)]
    crate::source::work_metrics::candidate();
    let FrozenProgram {
        mut modules,
        classifications,
        source_bodies,
    } = frozen;
    let root = inputs.root;
    let options = inputs.options;
    let source_inputs = inputs.sources;
    // Specializations can refer to caller declarations. Attach those edges before
    // verifying for optimization or sealing the final linked program.
    trait_requirements::attach(&mut modules, &options.cancel)?;

    let mut evidence = updates::build(
        &modules,
        updates::EvidenceInputs {
            sources: update_records::attach_bodies(
                &source_inputs.sources,
                source_bodies,
                &options.cancel,
            )
            .map_err(|error| SourceProgramError::Lowering {
                module: Box::new(root.clone()),
                error: error.into(),
            })?,
            initializers: source_inputs.initializers.clone(),
            selections: vec![],
            classifications: classifications.into_iter().collect(),
        },
        &options.cancel,
    )
    .map_err(|error| SourceProgramError::Update {
        stage: "capture preoptimization evidence",
        error,
    })?;
    evidence.source_manifest = inputs.source_manifest.cloned();
    let (modules, evidence) =
        update_records::optimize(modules, evidence, options).map_err(|error| {
            SourceProgramError::Lowering {
                module: Box::new(root.clone()),
                error,
            }
        })?;
    verify_program(
        MirProgram {
            root: root.clone(),
            modules,
            exports: inputs.exports.clone(),
            update_evidence: evidence,
        },
        &options.cancel,
    )
    .map_err(SourceProgramError::Verification)
}

pub(super) fn check_retained(
    candidate: &VerifiedMirProgram,
    retained: &DemandEnvelope,
    update_budget: &mut Budget<'_>,
    inputs: &CandidateInputs<'_>,
) -> Result<(), SourceProgramError> {
    let options = inputs.options;
    let current =
        publication_demands(candidate.update_evidence(), update_budget).map_err(|error| {
            SourceProgramError::Update {
                stage: "collect publication demands",
                error,
            }
        })?;
    let retained = union_demands(retained, &current, update_budget).map_err(|error| {
        SourceProgramError::Update {
            stage: "union retained demands",
            error,
        }
    })?;
    let natives = candidate
        .modules()
        .iter()
        .flat_map(|module| module.native_applications())
        .map(|import| NativeClosure {
            import,
            callbacks: None,
        })
        .collect::<Vec<_>>();
    let mut coverage = candidate.update_coverage();
    coverage.natives = &natives;
    let proofs = update_requests::proof_catalog(
        candidate.modules().iter().map(|module| {
            (
                &module.identity,
                &module.abi,
                module.enumerations.as_slice(),
            )
        }),
        &options.cancel,
    )
    .map_err(|error| SourceProgramError::Update {
        stage: "prepare candidate retained-demand proofs",
        error: error.into(),
    })?;
    check_coverage(&retained, &coverage, &proofs, update_budget).map_err(|error| {
        SourceProgramError::Update {
            stage: "validate final retained coverage",
            error,
        }
    })
}
