//! Initialization and resumable processing of one module's retained products.

use crate::source::{
    admission::CheckedModule,
    lower::{
        LoweringRequests, MirLoweringError, ModuleLowering, ModuleLoweringInputs,
        ModuleLoweringProducts, ModuleLoweringUsage, abi, function,
        instances::{InstanceBody, InstancePlanner, MirLoweringOptions},
        statics,
    },
};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::exec_types::named::FunctionOrigin;
use kagari_hir::hir::item::{Item, function::FunctionKind};
use kagari_sema::{resolver::resolved::ResolvedName, semantic::signatures::FunctionImplementation};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use std::{collections::HashSet, mem, ptr};

impl<'a> ModuleLowering<'a> {
    /// Prepare declaration obligations without seeding executable roots.
    /// Dormant platform owners still supply checked contracts for resolution.
    ///
    /// `available` is the original limit less preceding modules' output debits.
    /// Only its instruction/generic allowance may change between processing steps.
    pub fn initialize(
        module: &'a CheckedModule<'a>,
        inputs: &ModuleLoweringInputs<'_>,
        available: &MirLoweringOptions,
    ) -> Result<Self, MirLoweringError> {
        Self::check_owner(module, inputs)?;
        available
            .cancel
            .check()
            .map_err(|_| MirLoweringError::Cancelled)?;
        #[cfg(test)]
        crate::source::work_metrics::initialize();
        let scoped = inputs.scope_module(module, &available.cancel)?;
        let catalog = scoped.view();
        Ok(Self {
            owner: module,
            instances: Default::default(),
            functions: Vec::new(),
            layouts: Default::default(),
            bridges: Default::default(),
            abi: abi::collect_module_abi(module, catalog)?,
            classifications: Vec::new(),
            source_bodies: Vec::new(),
            failed_in: None,
            ready: false,
        })
    }

    /// Admit demand deltas and finish the local body/layout/bridge fixed point.
    ///
    /// Completed bodies and admission charges survive late demand batches.
    /// Closed generated bridge applications may be delivered
    /// in `constructions`; they increase only the output debit. The parent must
    /// check that debit against the whole program allowance before publication.
    /// A failure during processing invalidates this state for further use.
    pub fn process(
        &mut self,
        requests: &LoweringRequests,
        inputs: &ModuleLoweringInputs<'_>,
        available: &MirLoweringOptions,
    ) -> Result<ModuleLoweringUsage, MirLoweringError> {
        self.check_budget(available)?;
        let module = self.owner;
        Self::check_owner(module, inputs)?;
        let scoped = inputs.scope_module(module, &available.cancel)?;
        let mut planner = InstancePlanner::new(
            module,
            available,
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
        Ok(self.usage())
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
            seed(module, planner)?;
        }
        planner.span_origin = None;
        planner.request_products(&requests.products)?;
        planner.request_publication(requests)?;
        for request in &requests.boxes {
            planner.prepare_boxing_proofs(request)?;
        }
        loop {
            self.drain_bodies(planner)?;
            self.layouts
                .collect(module, planner, &self.functions, &self.bridges)?;
            let Some(bridge) = self.bridges.prepare(planner)? else {
                break;
            };
            // Preparing concrete bridge dependencies can admit bodies, tables and layouts.
            // Concrete wrappers need the target's completed executable signature.
            self.drain_bodies(planner)?;
            self.bridges.emit(
                planner,
                &mut self.abi,
                &self.functions,
                &mut self.classifications,
                bridge,
            )?;
        }

        planner.check()
    }

    fn drain_bodies(&mut self, planner: &mut InstancePlanner<'_>) -> Result<(), MirLoweringError> {
        while let Some(instance) = planner.instances.get(self.functions.len()).cloned() {
            planner.check()?;
            planner.span_origin = instance.origin.clone();
            let origin = planner.origin(&instance)?;
            let identity = instance.lower(
                planner.catalog,
                planner.options,
                instance.body.diagnostic_span(origin),
            )?;
            let classification = instance.classification.lower(&identity);
            let authored = match instance.body {
                InstanceBody::Function(id) => Some(ResolvedName::Function(id)),
                InstanceBody::Static(id) => Some(ResolvedName::Static(id)),
                InstanceBody::Protocol(_) => None,
            };
            let source = if let Some(authored) = authored {
                Some(
                    origin
                        .environment()
                        .definition(authored)
                        .ok_or(MirLoweringError::MissingBinding(
                            "emitted body source owner",
                        ))?
                        .clone(),
                )
            } else {
                None
            };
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
                            .iter()
                            .find(|function| function.id == id)
                            .ok_or(MirLoweringError::MissingTypedFunction(id))?;
                        function::lower_function(origin, catalog, function, instance, planner)?
                    }
                    InstanceBody::Static(id) => {
                        statics::lower_initializer(origin, catalog, id, instance, planner)?
                    }
                    InstanceBody::Protocol(_) => {
                        return Err(MirLoweringError::MissingBinding("protocol helper recipe"));
                    }
                }
            };
            planner.check()?;
            planner.span_origin = None;
            debug_assert_eq!(function.id.index(), self.functions.len());
            self.classifications
                .push((identity.clone(), classification));
            if let Some(source) = source {
                if identity.relocated_local().is_some() {
                    self.abi.function_origins.push(FunctionOrigin {
                        authored: source.clone(),
                        placement: identity.clone(),
                    });
                }
                self.source_bodies.push((source, identity));
            }
            #[cfg(test)]
            crate::source::work_metrics::body();
            self.functions.push(function);
        }
        Ok(())
    }

    /// Recheck retained local charges after preceding modules' output grows.
    ///
    /// This does not debit output or reset counters. Errors report the supplied
    /// prefix allowance; the parent remaps it to the original public limit.
    pub fn check_budget(&self, available: &MirLoweringOptions) -> Result<(), MirLoweringError> {
        available
            .cancel
            .check()
            .map_err(|_| MirLoweringError::Cancelled)?;
        if let Some(error) = &self.instances.failure {
            return Err(MirLoweringError::diagnostic(error.clone()));
        }
        if self.failed_in.is_some() {
            return Err(MirLoweringError::MissingBinding("failed module lowering"));
        }
        for (used, limit, resource) in [
            (
                self.instances.generic_count,
                available.max_generic_instances,
                "generic instances",
            ),
            (
                self.instances.instruction_count,
                available.max_instructions,
                "generated instructions",
            ),
        ] {
            if used > limit {
                return Err(MirLoweringError::diagnostic(Diagnostic::error(
                    DiagnosticKind::CompileLimitExceeded { resource, limit },
                )));
            }
        }
        Ok(())
    }

    /// Return local charges and the old program driver's independent output debit.
    /// Instruction debit counts emitted instructions/terminators, not source work.
    pub fn usage(&self) -> ModuleLoweringUsage {
        let products = self.products();
        let functions = || products.functions.iter().chain(products.bridge_functions);
        ModuleLoweringUsage {
            generic_admissions: self.instances.generic_count,
            instruction_charges: self.instances.instruction_count,
            generic_products: functions()
                .filter(|function| !function.instance.arguments.is_empty())
                .count()
                + products
                    .structures
                    .iter()
                    .filter(|layout| !layout.arguments.is_empty())
                    .count()
                + products
                    .enumerations
                    .iter()
                    .filter(|layout| !layout.arguments.is_empty())
                    .count()
                + products
                    .interface_instances
                    .iter()
                    .filter(|instance| !instance.arguments.is_empty())
                    .count()
                + products
                    .native_targets
                    .iter()
                    .filter(|target| !target.instance.arguments.is_empty())
                    .count(),
            instructions: functions()
                .flat_map(|function| &function.blocks)
                .map(|block| {
                    block.instructions.len()
                        + usize::from(block.terminator.is_some())
                        + block.edge_arguments.iter().map(Vec::len).sum::<usize>()
                })
                .sum(),
        }
    }

    pub fn products(&self) -> ModuleLoweringProducts<'_> {
        ModuleLoweringProducts {
            functions: &self.functions,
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
                .functions()
                .iter()
                .find(|signature| signature.id == function.id)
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
        .implementations()
        .filter(|item| {
            item.id.module() == module.source().module_identity() && item.generic_params.is_empty()
        })
        .collect();
    implementations.sort_by(|left, right| left.id.cmp(&right.id));
    planner.span_origin = None;
    for implementation in implementations {
        planner.record_interface(&implementation.id, &[], Default::default())?;
    }
    Ok(())
}
