//! Candidate-only metadata completion, optimization and independent proof coverage.

use crate::source::{
    admission::CheckedCompilation,
    lower::{MirLoweringError, instances::MirLoweringOptions},
    program::{
        SourceProgramError, boxing_evidence,
        scheduler::FrozenProgram,
        trait_requirements,
        update_records::{self, SourceInputs},
        update_requests,
    },
    source_package::build_source_manifest,
};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::{
    exports::ProgramExports,
    updates::{DemandEnvelope, demands::check_coverage, limits::Budget},
};
use kagari_mir::program::{VerifiedMirProgram, optimize_program, records::MirProgram, updates};
use std::collections::HashSet;

pub(super) struct CandidateInputs<'a> {
    pub root: &'a ModuleIdentity,
    pub options: &'a MirLoweringOptions,
    pub sources: &'a SourceInputs,
    pub compilation: &'a CheckedCompilation<'a>,
    pub retained: &'a DemandEnvelope,
    pub exports: &'a ProgramExports,
}

pub(super) fn build(
    mut frozen: FrozenProgram,
    inputs: &CandidateInputs<'_>,
    before_optimization: Option<&dyn Fn()>,
) -> Result<VerifiedMirProgram, SourceProgramError> {
    #[cfg(test)]
    crate::source::work_metrics::candidate();
    let options = inputs.options;
    let cancel = &options.cancel;
    let root = inputs.root;
    let lowering = |error| SourceProgramError::Lowering {
        module: Box::new(root.clone()),
        error: MirLoweringError::from(error),
    };
    // Specializations can refer to caller declarations. Complete these
    // dependencies before verifying and optimizing the linked program.
    trait_requirements::attach(&mut frozen.modules, cancel)?;
    let owners: HashSet<_> = frozen
        .modules
        .iter()
        .map(|module| module.identity.clone())
        .collect();
    let manifest = build_source_manifest(inputs.compilation, |id| owners.contains(id), cancel)
        .map_err(lowering)?;
    let FrozenProgram {
        modules,
        boxing_proofs,
        classifications,
        source_bodies,
    } = frozen;
    let mut sources = update_records::attach_bodies(&inputs.sources.sources, source_bodies, cancel)
        .map_err(lowering)?;
    sources.retain(|record| owners.contains(record.declaration.module()));
    let initializers = inputs
        .sources
        .initializers
        .iter()
        .filter(|record| owners.contains(record.declaration.module()))
        .cloned()
        .collect();
    let mut evidence = updates::build(
        &modules,
        updates::EvidenceInputs {
            sources,
            initializers,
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
    boxing_evidence::retain_constructions(&mut evidence, inputs.retained, &mut budget)
        .map_err(boxing_error)?;
    evidence.source_manifest = Some(manifest);
    if let Some(notify) = before_optimization {
        let cancelled = |_| SourceProgramError::Lowering {
            module: Box::new(root.clone()),
            error: MirLoweringError::Cancelled,
        };
        cancel.check().map_err(cancelled)?;
        notify();
        cancel.check().map_err(cancelled)?;
    }
    optimize_program(
        MirProgram {
            overflow: options.overflow,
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
    update_budget: &mut Budget<'_>,
    inputs: &CandidateInputs<'_>,
) -> Result<(), SourceProgramError> {
    let options = inputs.options;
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
        inputs.retained,
        &candidate.update_coverage(),
        &proofs,
        update_budget,
    )
    .map(|_| ())
    .map_err(|error| SourceProgramError::Update {
        stage: "validate final retained coverage",
        error,
    })
}
