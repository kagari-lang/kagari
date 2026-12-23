//! Complete source metadata before optimizing and verifying a full program.

use crate::source::{
    admission::CheckedCompilation,
    lower::{MirLoweringError, instances::MirLoweringOptions},
    program::{
        PreparedProgram, SourceProgramError, boxing_evidence, dependencies,
        scheduler::FrozenProgram, update_records::SourceInputs,
    },
    source_package::build_source_manifest,
};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::exports::ProgramExports;
use kagari_mir::program::{
    ProgramError, VerifiedMirProgram, link_source_program, records::MirProgram, updates,
};
use std::{collections::HashSet, num::NonZeroUsize};

pub(super) struct CandidateInputs<'a> {
    pub root: &'a ModuleIdentity,
    pub options: &'a MirLoweringOptions,
    pub sources: SourceInputs,
    pub compilation: &'a CheckedCompilation<'a>,
    pub exports: ProgramExports,
}

pub(super) fn build(
    mut frozen: FrozenProgram,
    inputs: CandidateInputs<'_>,
    jobs: NonZeroUsize,
) -> Result<PreparedProgram, SourceProgramError> {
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
    let sources = inputs
        .sources
        .sources
        .into_iter()
        .filter(|record| owners.contains(record.declaration.module()))
        .collect();
    let initializers = inputs
        .sources
        .initializers
        .into_iter()
        .filter(|record| owners.contains(record.declaration.module()))
        .collect();
    Ok(PreparedProgram {
        input: MirProgram {
            overflow: options.overflow,
            root: root.clone(),
            modules,
            interface_views,
            exports: inputs.exports,
            update_evidence: updates::EvidenceInputs {
                sources,
                initializers,
                selections: vec![],
                classifications: classifications.into_iter().collect(),
            },
        },
        source_bodies,
        boxing_proofs,
        manifest,
        jobs,
        optimization: options.optimization.clone(),
        cancel: cancel.clone(),
    })
}

impl PreparedProgram {
    /// Capture evidence before any pass, then verify and link the owned bodies.
    pub fn verify(
        self,
        before_optimization: Option<&dyn Fn()>,
    ) -> Result<VerifiedMirProgram, ProgramError> {
        let cancel = &self.cancel;
        let boxing_proofs = self.boxing_proofs;
        let manifest = self.manifest;
        link_source_program(
            self.input,
            &self.optimization,
            self.source_bodies,
            move |evidence| {
                boxing_evidence::attach(evidence, &boxing_proofs, cancel)?;
                evidence.manifest(manifest);
                if let Some(notify) = before_optimization {
                    cancel.check()?;
                    notify();
                    cancel.check()?;
                }
                Ok(())
            },
            self.jobs,
            cancel,
        )
    }
}
