//! Compilation-owned module states, deterministic delivery and prefix accounting.

use crate::source::{
    admission::CheckedCompilation,
    lower::{
        BoxingProofs, FinishedModule, MirLoweringError, ModuleLowering, ModuleLoweringInputs,
        ModuleLoweringUsage, instances::MirLoweringOptions,
    },
    program::{
        SourceProgramError, demand_planning::DemandSummaries, discovery::Discovery,
        executable::Requirements, update_requests::RequestQueue,
    },
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::evidence::Demands;
use kagari_exec::{
    call_contracts::construction::ConstructionMethod,
    exec_types::ConcreteFunctionIdentity,
    updates::{
        BodyClassification, DemandEnvelope, DemandRequests,
        limits::{Budget, UpdateError},
    },
};
use kagari_mir::{
    function::MirModule,
    program::{ProgramError, ProgramErrorKind, records::InterfaceView},
};

use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::NominalTy;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

pub(super) struct ScheduledModule<'a> {
    pub identity: &'a ModuleIdentity,
    pub state: ModuleLowering<'a>,
    pub usage: Option<ModuleLoweringUsage>,
}

pub(super) struct FrozenProgram {
    pub interface_views: BTreeMap<NominalTy, InterfaceView>,
    pub modules: Vec<MirModule>,
    pub boxing_proofs: Vec<BoxingProofs>,
    pub classifications: Vec<(ConcreteFunctionIdentity, BodyClassification)>,
    pub source_bodies: Vec<(DefinitionId, ConcreteFunctionIdentity)>,
}

pub(super) struct Scheduler<'a> {
    compilation: &'a CheckedCompilation<'a>,

    root: &'a ModuleIdentity,
    options: &'a MirLoweringOptions,
    inputs: ModuleLoweringInputs<'a>,
    states: Vec<ScheduledModule<'a>>,
    requests: RequestQueue,
    discovery: Discovery,
    requirements: Requirements,
}

impl<'a> Scheduler<'a> {
    pub fn new(
        compilation: &'a CheckedCompilation<'a>,
        root: &'a ModuleIdentity,
        options: &'a MirLoweringOptions,
        requests: RequestQueue,
        requirements: Requirements,
    ) -> Result<Self, SourceProgramError> {
        let inputs = ModuleLoweringInputs::new(compilation, &options.cancel)
            .map_err(|error| lowering_error(root, error, options))?;
        Ok(Self {
            compilation,
            root,
            options,
            inputs,
            states: Vec::new(),
            requests,
            discovery: Discovery::default(),
            requirements,
        })
    }

    /// Close both the current products and all historical requests before freezing.
    pub fn close_demands(
        &mut self,
        published: Option<&Demands>,
        retained: &DemandEnvelope,
        budget: &mut Budget<'_>,
    ) -> Result<(), SourceProgramError> {
        if let Some(published) = published {
            self.discovery.views.retained(published);
        }
        let mut summaries = DemandSummaries::default();
        loop {
            let methods = self.close()?;
            let batch = summaries.expand(&self.states, &methods, retained, budget)?;
            if batch.is_empty() {
                return Ok(());
            }
            if !self.apply(batch)? {
                return Err(SourceProgramError::Update {
                    stage: "materialize retained requests",
                    error: UpdateError::MissingCoverage,
                });
            }
        }
    }

    /// Reach a local product fixed point without making candidates or rescanning old MIR.
    fn close(&mut self) -> Result<Vec<ConstructionMethod>, SourceProgramError> {
        loop {
            #[cfg(test)]
            crate::source::work_metrics::round();
            self.options.cancel.check().map_err(|_| ProgramError {
                module: Box::new(self.root.clone()),
                kind: ProgramErrorKind::Cancelled,
            })?;
            let processed = self.process_pending()?;
            self.discovery.scan(
                &self.states,
                self.compilation,
                &mut self.requests,
                &mut self.requirements,
                self.root,
                self.options,
            )?;
            self.discovery
                .views
                .close(
                    self.compilation,
                    self.inputs.catalog(),
                    self.options,
                    &mut self.requirements,
                    &mut self.requests,
                )
                .map_err(|e| lowering_error(self.root, e, self.options))?;
            let newly_required = self.states.iter().any(|module| {
                module.usage.is_none() && !self.requirements.dormant(module.identity)
            });
            if newly_required || self.requests.has_pending() {
                if !processed {
                    return Err(lowering_error(
                        self.root,
                        MirLoweringError::MissingBinding("requested output module"),
                        self.options,
                    ));
                }
                continue;
            }
            if let Some(methods) = self.discovery.close_constructions(
                &self.states,
                self.compilation.modules(),
                &mut self.requests,
                self.root,
                self.options,
            )? {
                return Ok(methods);
            }
        }
    }

    fn process_pending(&mut self) -> Result<bool, SourceProgramError> {
        let mut available = self.options.clone();
        let mut processed = false;
        for (index, module) in self.compilation.modules().iter().enumerate() {
            let identity = module.source().module_identity();
            let delta = self
                .requests
                .take_pending(identity)
                .map_err(|error| lowering_error(identity, error, self.options))?;
            if index == self.states.len() {
                let state = ModuleLowering::initialize(module, &self.inputs, &available)
                    .map_err(|error| lowering_error(identity, error, self.options))?;
                self.states.push(ScheduledModule {
                    identity,
                    state,
                    usage: None,
                });
            }
            if !delta.is_empty() {
                self.requirements.activate(identity);
            }
            let retained = &mut self.states[index];
            if self.requirements.dormant(identity) {
                continue;
            }
            let usage = match retained.usage {
                Some(usage) if delta.is_empty() => {
                    retained
                        .state
                        .check_budget(&available)
                        .map_err(|error| lowering_error(identity, error, self.options))?;
                    usage
                }
                _ => {
                    let usage = retained
                        .state
                        .process(&delta, &self.inputs, &available)
                        .map_err(|error| {
                            lowering_error(retained.state.failure_module(), error, self.options)
                        })?;
                    retained.usage = Some(usage);
                    processed = true;
                    usage
                }
            };
            debit(&mut available, usage, identity, self.options)?;
        }
        Ok(processed)
    }

    fn apply(&mut self, batch: DemandRequests) -> Result<bool, SourceProgramError> {
        self.requests
            .apply(batch, &self.options.cancel)
            .map_err(|error| lowering_error(self.root, error, self.options))
    }

    /// Consume discovery state and move closed products into one candidate.
    pub fn finish(mut self) -> Result<FrozenProgram, SourceProgramError> {
        let mut available = self.options.clone();
        let mut frozen = FrozenProgram {
            interface_views: self.discovery.views.closed,
            modules: Vec::new(),
            boxing_proofs: Vec::new(),
            classifications: Vec::new(),
            source_bodies: Vec::new(),
        };
        for (source, retained) in self.compilation.modules().iter().zip(self.states) {
            let identity = source.source().module_identity();
            let Some(usage) = retained.usage else {
                continue;
            };
            let FinishedModule {
                mut module,
                boxing_proofs,
                classifications,
                source_bodies,
            } = retained
                .state
                .finish(&self.inputs, &available)
                .map_err(|error| lowering_error(identity, error, self.options))?;
            self.requirements.attach(&mut module);
            frozen.modules.push(module);
            frozen.boxing_proofs.extend(boxing_proofs);
            frozen.classifications.extend(classifications);
            frozen.source_bodies.extend(source_bodies);
            debit(&mut available, usage, identity, self.options)?;
        }
        Ok(frozen)
    }
}

fn debit(
    available: &mut MirLoweringOptions,
    usage: ModuleLoweringUsage,
    owner: &ModuleIdentity,
    options: &MirLoweringOptions,
) -> Result<(), SourceProgramError> {
    available.max_generic_instances = available
        .max_generic_instances
        .checked_sub(usage.generic_products)
        .ok_or_else(|| limit_error(owner, "generic instances", options.max_generic_instances))?;
    available.max_instructions = available
        .max_instructions
        .checked_sub(usage.instructions)
        .ok_or_else(|| limit_error(owner, "generated instructions", options.max_instructions))?;
    Ok(())
}

fn limit_error(owner: &ModuleIdentity, resource: &'static str, limit: usize) -> SourceProgramError {
    SourceProgramError::Lowering {
        module: Box::new(owner.clone()),
        error: MirLoweringError::diagnostic(Diagnostic::error(
            DiagnosticKind::CompileLimitExceeded { resource, limit },
        )),
    }
}

pub(super) fn lowering_error(
    owner: &ModuleIdentity,
    mut error: MirLoweringError,
    options: &MirLoweringOptions,
) -> SourceProgramError {
    if let MirLoweringError::Diagnostic(diagnostic) = &mut error
        && let DiagnosticKind::CompileLimitExceeded { resource, limit } = &mut diagnostic.kind
    {
        match *resource {
            "generic instances" => *limit = options.max_generic_instances,
            "generated instructions" => *limit = options.max_instructions,
            _ => {}
        }
    }
    SourceProgramError::Lowering {
        module: Box::new(owner.clone()),
        error,
    }
}
