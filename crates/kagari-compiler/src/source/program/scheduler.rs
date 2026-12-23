//! Compilation-owned module states and deterministic delivery.

use crate::source::{
    admission::CheckedCompilation,
    lower::{
        BoxingProofs, FinishedModule, MirLoweringError, ModuleLowering, ModuleLoweringInputs,
        instances::MirLoweringOptions,
    },
    program::{
        SourceProgramError, candidate::CandidateInputs, discovery::Discovery,
        executable::Requirements, exports, update_records, update_requests::RequestQueue,
    },
};
use kagari_base::{
    identity::{ModuleIdentity, definition::DefinitionId},
    observe,
    parallel::try_for_each_ordered,
};
use kagari_bytecode::patch::Directory;
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity, exports::ProgramExports, updates::BodyClassification,
};
use kagari_mir::{
    function::MirModule,
    program::{ProgramError, ProgramErrorKind, records::InterfaceView},
};
use kagari_sema::program::update::SourceChanges;

#[cfg(test)]
use crate::source::work_metrics;
use kagari_types::ty::NominalTy;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroUsize,
};

#[cfg(test)]
mod tests;

pub(super) struct ScheduledModule<'a> {
    pub identity: &'a ModuleIdentity,
    pub state: ModuleLowering<'a>,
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
    states: BTreeMap<usize, ScheduledModule<'a>>,
    requests: RequestQueue<'a>,
    discovery: Discovery,
    requirements: Requirements<'a>,
}

impl<'a> Scheduler<'a> {
    pub fn new(
        compilation: &'a CheckedCompilation<'a>,
        root: &'a ModuleIdentity,
        options: &'a MirLoweringOptions,
        requests: RequestQueue<'a>,
        requirements: Requirements<'a>,
    ) -> Result<Self, SourceProgramError> {
        let inputs = ModuleLoweringInputs::new(compilation, &options.cancel)
            .map_err(|error| lowering_error(root, error))?;
        Ok(Self {
            compilation,
            root,
            options,
            inputs,
            states: BTreeMap::new(),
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
            self.close(NonZeroUsize::MIN)?;
            let exports = exports::for_changes(
                self.compilation,
                self.states.values().map(|module| module.state.products()),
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

    pub fn close_program(
        &mut self,
        exports: ProgramExports,
        jobs: NonZeroUsize,
    ) -> Result<CandidateInputs<'a>, SourceProgramError> {
        self.initialize_modules()?;
        let cancel = &self.options.cancel;
        let sources = update_records::collect(self.compilation, &self.states, cancel)
            .map_err(|e| lowering_error(self.root, e.into()))?;
        let inputs = CandidateInputs {
            root: self.root,
            compilation: self.compilation,
            options: self.options,
            sources,
            exports,
        };
        self.requirements =
            Requirements::new(&inputs).map_err(|e| lowering_error(self.root, e.into()))?;

        self.discovery.views.exports(
            self.compilation
                .exports()
                .namespaces()
                .values()
                .map(AsRef::as_ref),
        );
        self.close(jobs)?;
        Ok(inputs)
    }

    fn initialize_modules(&mut self) -> Result<(), SourceProgramError> {
        for index in 0..self.compilation.modules().len() {
            self.initialize(index)?;
        }
        Ok(())
    }

    fn initialize(&mut self, index: usize) -> Result<(), SourceProgramError> {
        let module = &self.compilation.modules()[index];
        let identity = module.source().module_identity();
        let state = ModuleLowering::initialize(module, &self.inputs, self.options)
            .map_err(|error| lowering_error(identity, error))?;
        self.states
            .insert(index, ScheduledModule { identity, state });
        Ok(())
    }

    /// Reach a local product fixed point without making candidates or rescanning old MIR.
    fn close(&mut self, mut jobs: NonZeroUsize) -> Result<(), SourceProgramError> {
        loop {
            #[cfg(test)]
            work_metrics::round();
            self.options.cancel.check().map_err(|_| ProgramError {
                module: Box::new(self.root.clone()),
                kind: ProgramErrorKind::Cancelled,
            })?;
            let _stage = observe::span("instances.round");
            let processed = self.process_pending(jobs)?;
            // Discovery can propagate the same recursive application counter
            // to several owners. Charge all later deltas in compilation order.
            jobs = NonZeroUsize::MIN;
            self.discovery.scan(
                &mut self.states,
                &processed,
                &self.inputs,
                &mut self.requests,
                &mut self.requirements,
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
            if self.requirements.has_pending() || self.requests.has_pending() {
                if processed.is_empty() {
                    return Err(lowering_error(
                        self.root,
                        MirLoweringError::MissingBinding("requested output module"),
                    ));
                }
                continue;
            }
            if self
                .discovery
                .close_constructions(&mut self.requests, self.root, self.options)?
            {
                return Ok(());
            }
        }
    }

    fn process_pending(&mut self, jobs: NonZeroUsize) -> Result<Vec<usize>, SourceProgramError> {
        // Compilation indices, not arrival order, determine processing order.
        // A request can wake a dormant owner or extend a ready one.
        let modules = self.compilation.modules();
        let mut batch = self.requests.take_batch();
        for &index in &batch {
            self.requirements
                .activate(modules[index].source().module_identity());
        }
        while let Some(owner) = self.requirements.next_owner() {
            let index = self.compilation.module_index(&owner).ok_or_else(|| {
                lowering_error(&owner, MirLoweringError::MissingBinding("activated module"))
            })?;
            for demand in self.compilation.collection_demands(index) {
                self.requirements
                    .collection(demand, self.inputs.catalog(), &self.options.cancel)
                    .map_err(|e| lowering_error(&owner, e.into()))?;
            }
            batch.insert(index);
        }
        let mut declarations = self.requirements.take_declarations();
        for owner in declarations.iter().flat_map(|items| items.keys()) {
            batch.insert(self.compilation.module_index(owner).expect("checked owner"));
        }
        observe::count("instances.owner_visits", batch.len());
        observe::peak("instances.ready", batch.len());
        // Only the initial full-program roots are independent. They are
        // initialized, have no inherited origins and need no ABI extension.
        if jobs.get() > 1 && batch.len() > 1 && declarations.is_none() {
            return self.process_initial(batch, jobs);
        }
        let mut processed = Vec::with_capacity(batch.len());
        for index in batch {
            if !self.states.contains_key(&index) {
                self.initialize(index)?;
            }
            let retained = self.states.get_mut(&index).expect("initialized module");
            let identity = retained.identity;
            let delta = self.requests.take_pending(index);
            if let Some(pending) = &mut declarations {
                let mut items = pending.remove(identity).unwrap_or_default();
                if !retained.state.is_ready() || !items.is_empty() {
                    items.sort_unstable();
                    retained
                        .state
                        .extend_abi(&items, &self.inputs, self.options, |abi| {
                            self.requirements.observe(abi, &self.options.cancel)
                        })
                        .map_err(|e| lowering_error(identity, e))?;
                }
            }
            if retained.state.is_ready()
                && delta.is_empty()
                && !retained.state.has_pending_schemas()
            {
                processed.push(index);
                continue;
            }
            retained
                .state
                .process(&delta, &self.inputs, self.options)
                .map_err(|error| lowering_error(retained.state.failure_module(), error))?;
            processed.push(index);
        }
        Ok(processed)
    }

    fn process_initial(
        &mut self,
        batch: BTreeSet<usize>,
        jobs: NonZeroUsize,
    ) -> Result<Vec<usize>, SourceProgramError> {
        let mut processed = Vec::with_capacity(batch.len());
        let mut tasks = Vec::with_capacity(batch.len());
        for index in batch {
            self.options
                .cancel
                .check()
                .map_err(|_| lowering_error(self.root, MirLoweringError::Cancelled))?;
            let module = self.states.remove(&index).expect("initialized root");
            tasks.push((index, module, self.requests.take_pending(index)));
        }
        let compilation = self.compilation;
        let options = self.options;
        #[cfg(test)]
        let total = AtomicUsize::new(0);
        let workers = try_for_each_ordered(
            jobs,
            tasks.into_iter(),
            |local: &mut Option<ModuleLoweringInputs<'a>>, (index, mut module, delta)| {
                if local.is_none() {
                    *local = Some(
                        ModuleLoweringInputs::new(compilation, &options.cancel)
                            .map_err(|e| lowering_error(compilation.root(), e))?,
                    );
                }
                #[cfg(test)]
                let before = work_metrics::snapshot().bodies;
                module
                    .state
                    .process(&delta, local.as_ref().unwrap(), options)
                    .map_err(|e| lowering_error(module.state.failure_module(), e))?;
                #[cfg(test)]
                total.fetch_add(work_metrics::take_bodies_since(before), Ordering::Relaxed);
                Ok::<_, SourceProgramError>((index, module))
            },
            |(index, module)| {
                self.states.insert(index, module);
                processed.push(index);
                Ok(())
            },
        )?;
        #[cfg(test)]
        work_metrics::add_bodies(total.into_inner());
        observe::peak("instances.workers", workers);
        Ok(processed)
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
        for retained in self.states.into_values() {
            let identity = retained.identity;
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
