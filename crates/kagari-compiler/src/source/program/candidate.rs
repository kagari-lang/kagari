//! Candidate-only metadata completion, optimization and independent proof coverage.

use crate::source::{
    lower::instances::MirLoweringOptions,
    program::{
        SourceProgramError, boxing_evidence,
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
        demands::{check_coverage, publication_demands, union_demands},
        limits::Budget,
    },
};
use kagari_mir::program::{VerifiedMirProgram, optimize_program, records::MirProgram, updates};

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
        boxing_proofs,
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
    let boxing_error = |error| SourceProgramError::Update {
        stage: "preserve checked boxing proofs",
        error,
    };
    let mut budget = Budget::new(Default::default(), &options.cancel).map_err(boxing_error)?;
    boxing_evidence::attach(&mut evidence, &boxing_proofs, &mut budget).map_err(boxing_error)?;
    evidence.source_manifest = inputs.source_manifest.cloned();
    optimize_program(
        MirProgram {
            root: root.clone(),
            modules,
            exports: inputs.exports.clone(),
            update_evidence: evidence,
        },
        &options.optimization,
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
    let demands = if retained.is_empty() {
        current
    } else {
        union_demands(retained, &current, update_budget).map_err(|error| {
            SourceProgramError::Update {
                stage: "union retained demands",
                error,
            }
        })?
    };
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
    check_coverage(
        &demands,
        &candidate.update_coverage(),
        &proofs,
        update_budget,
    )
    .map_err(|error| SourceProgramError::Update {
        stage: "validate final retained coverage",
        error,
    })
}
