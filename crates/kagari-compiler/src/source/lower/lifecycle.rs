//! Initialization and resumable processing of one module's retained products.

use crate::source::{
    admission::CheckedModule,
    lower::{
        LoweringRequests, MirLoweringError, ModuleLowering, ModuleLoweringInputs,
        ModuleLoweringProducts, abi, function,
        instances::{Instance, InstanceBody, InstancePlanner, MirLoweringOptions},
        recursion::CallAncestry,
        statics,
    },
};
use kagari_base::{
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId,
        references::DefinitionReferenceError,
    },
    observe,
};
use kagari_exec::{
    exec_types::{ModuleContract, named::FunctionOrigin},
    updates::BodyClassification,
};
use kagari_hir::hir::item::{Item, function::FunctionKind};
use kagari_mir::function::MirFunction;
use kagari_sema::{resolver::resolved::ResolvedName, semantic::signatures::FunctionImplementation};
use std::{
    collections::{HashMap, HashSet},
    mem,
    ops::Range,
    ptr,
};

struct BodyBatch {
    remaining: Range<usize>,
    ancestry: CallAncestry,
}

struct LoweredBody {
    function: MirFunction,
    classification: BodyClassification,
    source: Option<DefinitionId>,
}

impl<'a> ModuleLowering<'a> {
    /// Prepare declaration obligations without seeding executable roots.
    /// Dormant platform owners still supply checked contracts for resolution.
    pub fn initialize(
        module: &'a CheckedModule<'a>,
        inputs: &ModuleLoweringInputs<'_>,
        options: &MirLoweringOptions,
    ) -> Result<Self, MirLoweringError> {
        Self::check_owner(module, inputs)?;
        options
            .cancel
            .check()
            .map_err(|_| MirLoweringError::Cancelled)?;
        #[cfg(test)]
        crate::source::work_metrics::initialize();
        Ok(Self {
            owner: module,
            instances: Default::default(),
            functions: Vec::new(),
            layouts: Default::default(),
            bridges: Default::default(),
            abi: if inputs.changes.is_some() {
                Default::default()
            } else {
                let scoped = inputs.scope_module(module, &options.cancel)?;
                abi::collect_module_abi(module, scoped.view())?
            },
            classifications: Vec::new(),
            source_bodies: Vec::new(),
            foreign_calls: HashMap::new(),
            failed_in: None,
            ready: false,
        })
    }

    /// Project each requested header once, then follow only its new dependencies.
    pub(in crate::source) fn extend_abi(
        &mut self,
        declarations: &[DefinitionId],
        inputs: &ModuleLoweringInputs<'_>,
        options: &MirLoweringOptions,
        observe: impl FnOnce(&ModuleContract) -> Result<(), DefinitionReferenceError>,
    ) -> Result<(), MirLoweringError> {
        let scoped = inputs.scope_module(self.owner, &options.cancel)?;
        self.layouts.pending_enums.extend(
            declarations
                .iter()
                .filter(|id| id.kind() == Some(DefinitionKind::Enum))
                .cloned(),
        );
        let delta = abi::project(self.owner, scoped.view(), Some(declarations), !self.ready)?;
        if self.ready {
            observe(&delta)?;
            self.abi.public_items.extend(delta.public_items);
            self.abi.named_declarations.extend(delta.named_declarations);
            self.abi.private_types.extend(delta.private_types);
            self.abi.trait_contracts.extend(delta.trait_contracts);
        } else {
            self.abi = delta;
        }
        Ok(())
    }

    /// Admit demand deltas and finish the local body/layout/bridge fixed point.
    ///
    /// Completed bodies survive late demand batches.
    /// A failure during processing invalidates this state for further use.
    pub fn process(
        &mut self,
        requests: &LoweringRequests,
        inputs: &ModuleLoweringInputs<'_>,
        options: &MirLoweringOptions,
    ) -> Result<(), MirLoweringError> {
        let _stage = observe::span("instances.process");
        if self.failed_in.is_some() {
            return Err(MirLoweringError::MissingBinding("failed module lowering"));
        }
        let module = self.owner;
        Self::check_owner(module, inputs)?;
        let scoped = inputs.scope_module(module, &options.cancel)?;
        let mut planner = InstancePlanner::new(
            module,
            options,
            inputs,
            scoped.view(),
            mem::take(&mut self.instances),
        );
        if let Err(mut error) = self.process_pending(module, requests, &mut planner) {
            // Only a diagnostic's offsets are relative to the active source.
            // Other failures still describe the module being assembled.
            let placement = module.source().module_identity();
            let mut failed_in = placement;
            if let MirLoweringError::Diagnostic(diagnostic) = &mut error {
                match &planner.span_origin {
                    Some(origin) => failed_in = origin,
                    None => diagnostic.span = None,
                }
            }
            self.failed_in = Some(failed_in.clone());
            return Err(error);
        }
        self.instances = planner.into_state();
        self.ready = true;
        Ok(())
    }

    pub(crate) fn failure_module(&self) -> &ModuleIdentity {
        self.failed_in
            .as_ref()
            .unwrap_or_else(|| self.owner.source().module_identity())
    }

    pub(super) fn check_owner(
        module: &CheckedModule<'_>,
        inputs: &ModuleLoweringInputs<'_>,
    ) -> Result<(), MirLoweringError> {
        if inputs
            .compilation
            .module(module.source().module_identity())
            .is_some_and(|admitted| ptr::eq(module, admitted))
        {
            Ok(())
        } else {
            Err(MirLoweringError::MissingBinding("lowering source module"))
        }
    }

    fn process_pending(
        &mut self,
        module: &CheckedModule<'_>,
        requests: &LoweringRequests,
        planner: &mut InstancePlanner<'_>,
    ) -> Result<(), MirLoweringError> {
        if !self.ready {
            if let Some(changes) = planner.changes {
                changes.seed(module, planner)?;
            } else {
                seed(module, planner)?;
            }
        }
        planner.span_origin = None;
        planner.request_products(requests)?;
        for request in &requests.boxes {
            planner.prepare_boxing_proofs(request)?;
        }
        loop {
            self.drain_bodies(planner)?;
            self.layouts
                .collect(module, planner, self.functions.as_slice(), &self.bridges)?;
            let Some(bridge) = self.bridges.prepare(planner)? else {
                break;
            };
            // Preparing concrete bridge dependencies can admit bodies, tables and layouts.
            // Concrete wrappers need the target's completed executable signature.
            self.drain_bodies(planner)?;
            self.bridges.emit(
                planner,
                &mut self.abi,
                self.functions.as_slice(),
                &mut self.classifications,
                bridge,
            )?;
        }

        planner.check()
    }

    fn drain_bodies(&mut self, planner: &mut InstancePlanner<'_>) -> Result<(), MirLoweringError> {
        let start = self.functions.len();
        let end = planner.instances.len();
        if start == end {
            return Ok(());
        }
        let limit = DefinitionReferenceError::LimitExceeded;
        let mut batches = vec![BodyBatch {
            remaining: start..end,
            ancestry: CallAncestry::default(),
        }];
        // The planner assigns append-only slots before discovering descendants.
        // Commit in that slot order even when a descendant completes first.
        let mut completed = HashMap::new();
        while let Some(batch) = batches.last_mut() {
            let Some(index) = batch.remaining.next() else {
                batches.pop();
                continue;
            };
            planner.ancestry = planner
                .pending_ancestry
                .remove(&index)
                .unwrap_or_else(|| batch.ancestry.clone());
            let instance = planner.instances[index].clone();
            let child_start = planner.instances.len();
            planner.foreign_calls = Some(HashMap::new());
            let body = lower_body(instance, planner)?;
            let child_end = planner.instances.len();
            let foreign_calls = planner
                .foreign_calls
                .take()
                .expect("active body call origins");
            if !foreign_calls.is_empty() {
                self.foreign_calls.try_reserve(1).map_err(|_| limit)?;
                self.foreign_calls.insert(index, foreign_calls);
            }

            if index == self.functions.len() {
                self.append_body(body);
                while let Some(body) = completed.remove(&self.functions.len()) {
                    self.append_body(body);
                }
            } else {
                completed.try_reserve(1).map_err(|_| limit)?;
                completed.insert(index, body);
            }

            if child_start < child_end {
                batches.try_reserve(1).map_err(|_| limit)?;
                batches.push(BodyBatch {
                    remaining: child_start..child_end,
                    ancestry: mem::take(&mut planner.ancestry),
                });
            }
        }
        planner.ancestry = CallAncestry::default();
        debug_assert!(completed.is_empty());
        Ok(())
    }

    fn append_body(&mut self, body: LoweredBody) {
        let LoweredBody {
            function,
            classification,
            source,
        } = body;
        debug_assert_eq!(function.id.index(), self.functions.len());
        let identity = &function.instance;
        self.classifications
            .push((identity.clone(), classification));
        if let Some(source) = source {
            if identity.relocated_local().is_some() {
                self.abi.function_origins.push(FunctionOrigin {
                    authored: source.clone(),
                    placement: identity.clone(),
                });
            }
            self.source_bodies.push((source, identity.clone()));
        }
        self.functions.push(function);
    }

    pub(in crate::source) fn has_pending_schemas(&self) -> bool {
        !self.layouts.pending_enums.is_empty()
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }

    pub fn products(&self) -> ModuleLoweringProducts<'_> {
        ModuleLoweringProducts {
            functions: self.functions.as_slice(),
            bridge_functions: &self.bridges.functions,
            native_targets: &self.instances.native_targets,
            interface_instances: &self.instances.interface_instances,
            boxing_proofs: &self.instances.boxing_proofs,
            proof_owners: &self.layouts.proof_owners,
            structures: &self.layouts.structures,
            enumerations: &self.layouts.enumerations,
            abi: &self.abi,
            classifications: &self.classifications,
            source_bodies: &self.source_bodies,
        }
    }
}

fn lower_body(
    instance: Instance,
    planner: &mut InstancePlanner<'_>,
) -> Result<LoweredBody, MirLoweringError> {
    planner.check()?;
    let _stage = observe::span("mir.lower");
    planner.span_origin = instance.origin.clone();
    let origin = planner.origin(&instance)?;
    let classification = instance.classification.clone();
    let definition = |name| {
        origin
            .environment()
            .definition(name)
            .cloned()
            .ok_or(MirLoweringError::MissingBinding(
                "emitted body source owner",
            ))
    };
    let source = match instance.body {
        InstanceBody::Function(id) => Some(definition(ResolvedName::Function(id))?),
        InstanceBody::Static(id) => Some(definition(ResolvedName::Static(id))?),
        InstanceBody::Derived(_) => Some(instance.key.declaration.clone()),
        InstanceBody::Protocol(_) => None,
    };
    if !instance.key.arguments.is_empty()
        && let Some(source) = &source
    {
        planner.ancestry.enter(source);
    }
    let scoped = planner.source_catalog(origin)?;
    let catalog = scoped.view();
    let function = if instance.callable.is_some() {
        function::lower_callable(origin, catalog, instance, planner)?
    } else if instance.protocol.is_some() {
        function::lower_protocol(origin, catalog, instance, planner)?
    } else if let Some(closure) = instance.closure {
        function::lower_closure(origin, catalog, closure, instance, planner)?
    } else {
        match instance.body {
            InstanceBody::Function(id) => {
                let function = origin
                    .headers()
                    .functions
                    .get(id.index())
                    .filter(|function| function.id == id)
                    .ok_or(MirLoweringError::MissingTypedFunction(id))?;
                function::lower_function(origin, catalog, function, instance, planner)?
            }
            InstanceBody::Derived(_) => {
                function::lower_derived(origin, catalog, instance, planner)?
            }
            InstanceBody::Static(id) => {
                statics::lower_initializer(origin, catalog, id, instance, planner)?
            }
            InstanceBody::Protocol(_) => {
                return Err(MirLoweringError::MissingBinding("protocol helper recipe"));
            }
        }
    };
    if let Some(source) = &source
        && planner.changes.is_some()
    {
        planner.reserve_local_cells(source, &function.instance)?;
    }
    planner.check()?;
    planner.span_origin = None;
    #[cfg(test)]
    crate::source::work_metrics::body();
    Ok(LoweredBody {
        classification: classification.lower(&function.instance),
        source,
        function,
    })
}

fn seed(
    module: &CheckedModule<'_>,
    planner: &mut InstancePlanner<'_>,
) -> Result<(), MirLoweringError> {
    planner.enqueue_statics()?;
    let callable_methods = module
        .headers()
        .impls
        .iter()
        .filter(|implementation| {
            implementation.trait_ref.is_none() || implementation.generic_params.is_empty()
        })
        .flat_map(|implementation| implementation.methods.iter().map(|method| method.function))
        .collect::<HashSet<_>>();
    for function in &module.headers().functions {
        if (matches!(function.kind, FunctionKind::User) || callable_methods.contains(&function.id))
            && function.generic_params.is_empty()
        {
            let signature = module
                .environment()
                .signatures()
                .function(function.id)
                .ok_or(MirLoweringError::MissingTypedFunction(function.id))?;
            if matches!(signature.implementation, FunctionImplementation::Native) {
                continue;
            }
            planner.enqueue(
                function.id,
                Vec::new(),
                module
                    .declaration_span(Item::Function(function.id))
                    .ok_or(MirLoweringError::MissingBinding("admitted function span"))?,
            )?;
        }
    }
    let mut implementations: Vec<_> = planner
        .module_catalog
        .implementations_in(module.source().module_identity())
        .iter()
        .filter(|item| item.generic_params.is_empty())
        .collect();
    implementations.sort_by(|left, right| left.id.cmp(&right.id));
    planner.span_origin = None;
    for implementation in implementations {
        planner.record_interface(&implementation.id, &[], Default::default())?;
    }
    Ok(())
}
