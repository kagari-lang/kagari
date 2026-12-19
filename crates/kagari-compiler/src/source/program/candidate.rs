//! Candidate-only metadata completion, optimization and independent proof coverage.

use crate::source::{
    admission::CheckedCompilation,
    lower::{MirLoweringError, instances::MirLoweringOptions},
    program::{
        SourceProgramError, boxing_evidence, dependencies,
        scheduler::FrozenProgram,
        update_records::{self, SourceInputs},
    },
    source_package::build_source_manifest,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::evidence::Demands;
use kagari_exec::{
    exports::ProgramExports,
    updates::{DemandEnvelope, demands::check_coverage},
};
use kagari_mir::program::{VerifiedMirProgram, compile_program, records::MirProgram, updates};
use std::collections::HashSet;

pub(super) struct CandidateInputs<'a> {
    pub root: &'a ModuleIdentity,
    pub options: &'a MirLoweringOptions,
    pub sources: &'a SourceInputs,
    pub compilation: &'a CheckedCompilation<'a>,
    pub published: Option<&'a Demands>,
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
    dependencies::attach(&mut frozen.modules, cancel)?;
    let owners: HashSet<_> = frozen
        .modules
        .iter()
        .map(|module| module.identity.clone())
        .collect();
    let manifest = build_source_manifest(inputs.compilation, |id| owners.contains(id), cancel)
        .map_err(lowering)?;
    let FrozenProgram {
        modules,
        interface_views,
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
    compile_program(
        MirProgram {
            overflow: options.overflow,
            root: root.clone(),
            modules,
            interface_views,
            exports: inputs.exports.clone(),
            update_evidence: updates::EvidenceInputs {
                sources,
                initializers,
                selections: vec![],
                classifications: classifications.into_iter().collect(),
            },
        },
        &options.optimization,
        |evidence| {
            boxing_evidence::attach(evidence, &boxing_proofs, cancel)?;
            evidence.source_manifest = Some(manifest);
            if let Some(notify) = before_optimization {
                cancel.check()?;
                notify();
                cancel.check()?;
            }
            Ok(())
        },
        cancel,
    )
    .map_err(SourceProgramError::Verification)
}

pub(super) fn check_retained(
    candidate: &VerifiedMirProgram,
    cancel: &CancellationToken,
    inputs: &CandidateInputs<'_>,
) -> Result<(), SourceProgramError> {
    check_coverage(inputs.retained, &candidate.update_coverage(), cancel)
        .map(|_| ())
        .map_err(|error| SourceProgramError::Update {
            stage: "validate final retained coverage",
            error,
        })
}
