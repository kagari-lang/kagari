//! Compilation-owned module states and deterministic delivery.

use crate::source::{
    admission::CheckedCompilation,
    lower::{
        BoxingProofs, FinishedModule, MirLoweringError, ModuleLowering, ModuleLoweringInputs,
        instances::MirLoweringOptions,
    },
    program::{
        SourceProgramError, demand_planning::DemandSummaries, discovery::Discovery,
        executable::Requirements, exports, update_requests::RequestQueue,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::{evidence::Demands, patch::Directory};
use kagari_exec::{
    call_contracts::construction::ConstructionMethod,
    exec_types::ConcreteFunctionIdentity,
    exports::ProgramExports,
    updates::{BodyClassification, DemandEnvelope, DemandRequests, UpdateError},
};
use kagari_mir::program::{
    ProgramError, ProgramErrorKind, records::InterfaceView, updates::planning::PlannedModule,
};
use kagari_sema::program::update::SourceChanges;

use kagari_types::ty::NominalTy;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

pub(super) struct ScheduledModule<'a> {
    pub identity: &'a ModuleIdentity,
    pub state: ModuleLowering<'a>,
}

pub(super) struct FrozenProgram {
    pub interface_views: BTreeMap<NominalTy, InterfaceView>,
    pub modules: Vec<PlannedModule>,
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
            .map_err(|error| lowering_error(root, error))?;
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

    pub fn close_changes(
        &mut self,
        base: &'a Directory,
        changes: &'a SourceChanges,
    ) -> Result<ProgramExports, SourceProgramError> {
        self.discovery
            .views
            .exports(changes.export_paths.values().map(AsRef::as_ref));
        self.inputs
            .select(
                base,
                changes,
                |owner| self.requirements.activate(owner),
                &self.options.cancel,
            )
            .map_err(|e| lowering_error(self.root, e))?;
        loop {
            self.close()?;
            let exports = exports::for_changes(
                self.compilation,
                self.states.iter().map(|module| module.state.products()),
                base,
                changes,
                &self.options.cancel,
            )
            .map_err(|e| lowering_error(self.root, e.into()))?;
            let mut additional = false;
            for owner in exports.namespaces.keys() {
                if self.requirements.dormant(owner) {
                    self.requirements.activate(owner);
                    additional = true;
                }
            }
            if !additional {
                return Ok(exports);
            }
        }
    }

    /// Close both the current products and all historical requests before freezing.
    pub fn close_demands(
        &mut self,
        published: Option<&Demands>,
        retained: &DemandEnvelope,
        cancel: &CancellationToken,
    ) -> Result<(), SourceProgramError> {
        self.discovery.views.exports(
            self.compilation
                .exports()
                .namespaces()
                .values()
                .map(AsRef::as_ref),
        );
        if let Some(published) = published {
            self.discovery.views.retained(published);
        }
        let mut summaries = DemandSummaries::default();
        loop {
            let methods = self.close()?;
            let batch = summaries.expand(&mut self.states, &methods, retained, cancel)?;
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
                &mut self.states,
                &self.inputs,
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
                .map_err(|e| lowering_error(self.root, e))?;
            let newly_required = self.states.iter().any(|module| {
                !module.state.is_ready() && !self.requirements.dormant(module.identity)
            });
            if newly_required || self.requests.has_pending() {
                if !processed {
                    return Err(lowering_error(
                        self.root,
                        MirLoweringError::MissingBinding("requested output module"),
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
        let mut processed = false;
        for (index, module) in self.compilation.modules().iter().enumerate() {
            let identity = module.source().module_identity();
            let delta = self
                .requests
                .take_pending(identity)
                .map_err(|error| lowering_error(identity, error))?;
            if index == self.states.len() {
                let state = ModuleLowering::initialize(module, &self.inputs, self.options)
                    .map_err(|error| lowering_error(identity, error))?;
                self.states.push(ScheduledModule { identity, state });
            }
            if !delta.is_empty() {
                self.requirements.activate(identity);
            }
            let retained = &mut self.states[index];
            if self.requirements.dormant(identity) {
                continue;
            }
            if !retained.state.is_ready() || !delta.is_empty() {
                retained
                    .state
                    .process(&delta, &self.inputs, self.options)
                    .map_err(|error| lowering_error(retained.state.failure_module(), error))?;
                processed = true;
            }
        }
        Ok(processed)
    }

    fn apply(&mut self, batch: DemandRequests) -> Result<bool, SourceProgramError> {
        self.requests
            .apply(batch, &self.options.cancel)
            .map_err(|error| lowering_error(self.root, error))
    }

    /// Consume discovery state and move closed products into one candidate.
    pub fn finish(mut self) -> Result<FrozenProgram, SourceProgramError> {
        let mut frozen = FrozenProgram {
            interface_views: self.discovery.views.closed,
            modules: Vec::new(),
            boxing_proofs: Vec::new(),
            classifications: Vec::new(),
            source_bodies: Vec::new(),
        };
        for (source, retained) in self.compilation.modules().iter().zip(self.states) {
            let identity = source.source().module_identity();
            if !retained.state.is_ready() {
                continue;
            }
            let FinishedModule {
                mut module,
                boxing_proofs,
                classifications,
                source_bodies,
            } = retained
                .state
                .finish(&self.inputs, self.options)
                .map_err(|error| lowering_error(identity, error))?;
            self.requirements.attach(&mut module);
            frozen.modules.push(module);
            frozen.boxing_proofs.extend(boxing_proofs);
            frozen.classifications.extend(classifications);
            frozen.source_bodies.extend(source_bodies);
        }
        Ok(frozen)
    }
}

pub(super) fn lowering_error(
    owner: &ModuleIdentity,
    error: MirLoweringError,
) -> SourceProgramError {
    SourceProgramError::Lowering {
        module: Box::new(owner.clone()),
        error,
    }
}
