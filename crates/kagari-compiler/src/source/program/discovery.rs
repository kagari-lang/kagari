//! Delta use extraction and contract-owned construction closure over retained summaries.

use crate::source::{
    lower::{
        MirLoweringError, ModuleLoweringInputs, ModuleLoweringProducts,
        instances::MirLoweringOptions,
    },
    program::{
        SourceProgramError, boxing_evidence,
        executable::Requirements,
        interface_requests::ForeignInterfaces,
        scheduler::{ScheduledModule, lowering_error},
        update_requests::RequestQueue,
        views::Views,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        references::{DefinitionReferenceError, check_cancel},
    },
    observe,
};
use kagari_exec::{
    call_contracts::construction::{
        ConstructionBody, closed_constructions, evidence::ConstructionSelection,
        native_construction,
    },
    declarations::collection::CollectionDemand,
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    native_import::NativeImport,
};

use kagari_mir::program::construction::{
    function_construction,
    methods::{ConstructionModule, construction_methods},
};
use kagari_types::ty::{Ty, substitution::TypeTransformError};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    mem,
};

#[derive(Clone, Copy, Default)]
struct ProductCursor {
    functions: usize,
    bridges: usize,
    natives: usize,
    interfaces: usize,
    boxing_proofs: usize,
    activated: bool,
    proof_owners: usize,
    structures: usize,
    enumerations: usize,
    classifications: usize,
    sources: usize,
}

impl ProductCursor {
    // Route only new products. The ABI's authored contracts are stable.
    // Generated tables and origins carry their own instance/proof records.
    fn activate(
        self,
        owner: &ModuleIdentity,
        products: &ModuleLoweringProducts<'_>,
        required: &mut Requirements,
        views: &mut Views,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        if !self.activated {
            required.declaration(owner, products.abi, cancel)?;
        }
        if self.proof_owners != products.proof_owners.len() {
            for supplier in products.proof_owners {
                check_cancel(cancel)?;
                required.edge(owner, supplier);
            }
        }
        for item in &products.structures[self.structures..] {
            required.observe(item, cancel)?;
            for field in &item.fields {
                views.add(&field.ty)
            }
        }
        for item in &products.enumerations[self.enumerations..] {
            required.observe(item, cancel)?;
            for member in item.variants.iter().flat_map(|v| &v.payload) {
                views.add(member)
            }
        }
        for (_, item) in &products.classifications[self.classifications..] {
            required.evidence(owner, item, cancel)?;
        }
        for (source, _) in &products.source_bodies[self.sources..] {
            required.edge(owner, source.module());
        }
        for proof in &products.boxing_proofs[self.boxing_proofs..] {
            required.evidence(proof.application.key.module(), &proof.witnesses, cancel)?;
            for witness in proof.witnesses.iter().flat_map(|root| root.tree()) {
                check_cancel(cancel)?;
                views.add(&witness.requirement.receiver);
                views.add(&Ty::interface(witness.requirement.interface.clone()));
            }
        }
        Ok(())
    }
}

// Match whole-program collection precedence even when an earlier module's
// native target or ordinary body is discovered after a later module's import.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SummaryOrigin {
    Script {
        module: usize,
        bridge: bool,
        function: usize,
    },
    Native {
        module: usize,
        section: NativeSection,
        body: usize,
        import: usize,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum NativeSection {
    Target,
    Function,
    Bridge,
}

#[derive(Default)]
pub(super) struct Discovery {
    pub views: Views,
    cursors: HashMap<usize, ProductCursor>,
    materialized: HashSet<ConcreteFunctionIdentity>,
    interfaces: HashSet<InterfaceTableApplication>,
    foreign: HashSet<(usize, InterfaceTableApplication)>,
    bodies: Vec<ConstructionBody>,
    body_indices: HashMap<ConcreteFunctionIdentity, (usize, SummaryOrigin)>,
}

impl Discovery {
    pub fn scan(
        &mut self,
        states: &mut BTreeMap<usize, ScheduledModule<'_>>,
        processed: &[usize],
        inputs: &ModuleLoweringInputs<'_>,
        requests: &mut RequestQueue,
        required: &mut Requirements,
        options: &MirLoweringOptions,
    ) -> Result<(), SourceProgramError> {
        let _stage = observe::span("instances.discover");
        let compilation = inputs.compilation;
        let sources = compilation.modules();
        let root = compilation.root();
        let error = |error| lowering_error(root, error);
        let boxing_error = |error| SourceProgramError::Update {
            stage: "discover nested boxing demands",
            error,
        };
        // Register the whole new output batch before routing uses. Otherwise a
        // generated adapter in a later module could be mistaken for a source root.
        for &index in processed {
            let source = &sources[index];
            let retained = &states[&index];
            let products = retained.state.products();
            let cursor = self.cursors.get(&index).copied().unwrap_or_default();
            let owner = source.source().module_identity();
            cursor
                .activate(owner, &products, required, &mut self.views, &options.cancel)
                .map_err(|cause| error(cause.into()))?;
            for function in products.functions[cursor.functions..]
                .iter()
                .chain(&products.bridge_functions[cursor.bridges..])
            {
                options
                    .cancel
                    .check()
                    .map_err(|_| error(MirLoweringError::Cancelled))?;
                required
                    .observe(function, &options.cancel)
                    .map_err(|cause| error(cause.into()))?;
                let slots = &function.semantic;
                for ty in slots
                    .params
                    .values()
                    .chain(&slots.result)
                    .chain(slots.locals.values())
                    .chain(slots.registers.values())
                    .chain(&function.instance.arguments)
                {
                    self.views.add(ty);
                }
                self.materialized.insert(function.instance.clone());
            }
            for native in &products.native_targets[cursor.natives..] {
                options
                    .cancel
                    .check()
                    .map_err(|_| error(MirLoweringError::Cancelled))?;
                required
                    .observe(native, &options.cancel)
                    .map_err(|cause| error(cause.into()))?;
                for ty in native
                    .signature
                    .params
                    .iter()
                    .chain([&native.signature.result])
                    .chain(&native.instance.arguments)
                {
                    self.views.add(ty);
                }
                // A foreign import retained for a local slot does not publish that
                // callback in its owning module.
                if native.instance.declaration.module() == owner {
                    self.materialized.insert(native.instance.clone());
                }
            }
            for instance in &products.interface_instances[cursor.interfaces..] {
                options
                    .cancel
                    .check()
                    .map_err(|_| error(MirLoweringError::Cancelled))?;
                required
                    .observe(instance, &options.cancel)
                    .map_err(|cause| error(cause.into()))?;
                for argument in &instance.arguments {
                    self.views.add(argument);
                }
                if instance.key.module() == owner {
                    self.interfaces.insert(instance.clone());
                }
            }
        }
        let foreign = ForeignInterfaces {
            compilation,
            root,
            cancel: &options.cancel,
        };
        for &index in processed {
            let source = &sources[index];
            let mut foreign_calls = mem::take(
                &mut states
                    .get_mut(&index)
                    .expect("processed module")
                    .state
                    .foreign_calls,
            );
            let products = states[&index].state.products();
            let cursor = self.cursors.get(&index).copied().unwrap_or_default();
            let caller = source.source().module_identity();
            if !cursor.activated {
                for demand in compilation.collection_demands(index) {
                    let provider = compilation
                        .module_index(demand.provider())
                        .and_then(|i| states.get(&i));
                    self.request_collection(
                        demand,
                        provider,
                        inputs,
                        requests,
                        required,
                        &options.cancel,
                    )
                    .map_err(|cause| lowering_error(caller, cause))?;
                }
            }
            for (bridge, function_index, function) in products.functions[cursor.functions..]
                .iter()
                .enumerate()
                .map(|(i, function)| (false, cursor.functions + i, function))
                .chain(
                    products.bridge_functions[cursor.bridges..]
                        .iter()
                        .enumerate()
                        .map(|(i, function)| (true, cursor.bridges + i, function)),
                )
            {
                #[cfg(test)]
                crate::source::work_metrics::scanned_body();
                observe::count("instances.scanned", 1);
                let uses = function
                    .callable_uses(&options.cancel)
                    .map_err(|cause| error(construction_error(cause)))?;
                let mut call_origins = if bridge {
                    None
                } else {
                    foreign_calls.remove(&function_index)
                };
                for instance in uses.functions {
                    if !self.materialized.contains(&instance)
                        && !inputs
                            .installed(&instance, &options.cancel)
                            .map_err(error)?
                    {
                        let origin = call_origins
                            .as_mut()
                            .and_then(|origins| origins.remove(&instance));
                        requests.function_from(instance, origin).map_err(error)?;
                    }
                }
                for instance in uses.interfaces {
                    if self.foreign.insert((index, instance.clone())) {
                        foreign.request(caller, &instance, requests)?;
                    }
                }
                let body = function_construction(function, products.functions, &options.cancel)
                    .map_err(|cause| error(construction_error(cause)))?;
                self.record_body(
                    body,
                    SummaryOrigin::Script {
                        module: index,
                        bridge,
                        function: function_index,
                    },
                );
                for (import_index, import) in uses.natives.into_iter().enumerate() {
                    self.record_native(
                        import,
                        SummaryOrigin::Native {
                            module: index,
                            section: if bridge {
                                NativeSection::Bridge
                            } else {
                                NativeSection::Function
                            },
                            body: function_index,
                            import: import_index,
                        },
                    );
                }
            }
            for (import_index, import) in
                products.native_targets[cursor.natives..].iter().enumerate()
            {
                options
                    .cancel
                    .check()
                    .map_err(|_| error(MirLoweringError::Cancelled))?;
                for call in &import.callables {
                    options
                        .cancel
                        .check()
                        .map_err(|_| error(MirLoweringError::Cancelled))?;
                    if !self.materialized.contains(&call.instance)
                        && !inputs
                            .installed(&call.instance, &options.cancel)
                            .map_err(error)?
                    {
                        requests.function(call.instance.clone()).map_err(error)?;
                    }
                }
                self.record_native(
                    import,
                    SummaryOrigin::Native {
                        module: index,
                        section: NativeSection::Target,
                        body: 0,
                        import: cursor.natives + import_index,
                    },
                );
            }
            for instance in &products.interface_instances[cursor.interfaces..] {
                if self.foreign.insert((index, instance.clone())) {
                    foreign.request(caller, instance, requests)?;
                }
            }
            // A parent's own bounds can select additional boxes not mentioned in
            // the child's body or its bound evidence. Close those demands as well.
            for proof in &products.boxing_proofs[cursor.boxing_proofs..] {
                let mut apps = Vec::new();
                for witness in &proof.witnesses {
                    options
                        .cancel
                        .check()
                        .map_err(|cause| boxing_error(cause.into()))?;
                    if let ConstructionSelection::Declared { constructions, .. } =
                        &witness.selection
                    {
                        boxing_evidence::collect_apps(constructions, &mut apps, &options.cancel)
                            .map_err(boxing_error)?;
                    }
                }
                for app in apps {
                    if app.key.authored().is_some() {
                        requests.boxing(app.clone()).map_err(error)?;
                    }
                }
            }
            self.cursors.insert(
                index,
                ProductCursor {
                    functions: products.functions.len(),
                    bridges: products.bridge_functions.len(),
                    natives: products.native_targets.len(),
                    interfaces: products.interface_instances.len(),
                    boxing_proofs: products.boxing_proofs.len(),
                    activated: true,
                    proof_owners: products.proof_owners.len(),
                    structures: products.structures.len(),
                    enumerations: products.enumerations.len(),
                    classifications: products.classifications.len(),
                    sources: products.source_bodies.len(),
                },
            );
        }
        Ok(())
    }

    // An installed DTO can be the only use of these operations. Resolve against
    // the provider's checked declarations even before its first executable use.
    fn request_collection(
        &self,
        demand: &CollectionDemand,
        provider: Option<&ScheduledModule<'_>>,
        inputs: &ModuleLoweringInputs<'_>,
        requests: &mut RequestQueue,
        required: &mut Requirements,
        cancel: &CancellationToken,
    ) -> Result<(), MirLoweringError> {
        cancel.check()?;
        let missing = |method| MirLoweringError::MissingCollectionOperation {
            demand: Box::new(demand.clone()),
            method,
        };
        let provider = provider.ok_or_else(|| missing(CollectionDemand::CONSTRUCTOR))?;
        let items = &provider.state.products().abi.public_items;
        let operations = demand.resolve(items, cancel);
        cancel.check()?;
        let operations = operations.map_err(missing)?;
        let owner = demand.owner.module();
        required.evidence(owner, &demand.collection, cancel)?;
        required.evidence(owner, &demand.entries, cancel)?;
        for operation in operations {
            if !self.materialized.contains(&operation) && !inputs.installed(&operation, cancel)? {
                requests.function(operation)?;
            }
        }
        Ok(())
    }

    fn record_native(&mut self, import: &NativeImport, origin: SummaryOrigin) {
        if let Some(body) = native_construction(import) {
            self.record_body(body, origin);
        }
    }

    fn record_body(&mut self, body: ConstructionBody, origin: SummaryOrigin) {
        if let Some((index, previous)) = self.body_indices.get_mut(&body.identity) {
            if origin < *previous {
                self.bodies[*index] = body;
                *previous = origin;
            }
        } else {
            self.body_indices
                .insert(body.identity.clone(), (self.bodies.len(), origin));
            self.bodies.push(body);
        }
    }

    pub fn close_constructions(
        &self,
        states: &BTreeMap<usize, ScheduledModule<'_>>,
        requests: &mut RequestQueue,
        root: &ModuleIdentity,
        options: &MirLoweringOptions,
    ) -> Result<bool, SourceProgramError> {
        let views = states
            .values()
            .map(|retained| {
                let products = retained.state.products();
                ConstructionModule {
                    identity: retained.identity,
                    functions: products.functions,
                    bridge_functions: products.bridge_functions,
                    native_targets: products.native_targets,
                    interface_instances: products.interface_instances,
                    abi: products.abi,
                }
            })
            .collect::<Vec<_>>();
        let error = |cause| lowering_error(root, construction_error(cause));
        let methods = construction_methods(&views, &options.cancel).map_err(error)?;
        let constructions =
            closed_constructions(&self.bodies, &methods, &options.cancel).map_err(error)?;
        let mut changed = false;
        for instance in constructions {
            options
                .cancel
                .check()
                .map_err(|_| error(TypeTransformError::Cancelled))?;
            if !self.interfaces.contains(&instance) {
                let added = requests
                    .construction(instance.clone())
                    .map_err(|cause| lowering_error(root, cause))?;
                if !added {
                    return Err(lowering_error(
                        root,
                        MirLoweringError::MissingBinding("unmaterialized interface construction"),
                    ));
                }
                changed = true;
            }
            if instance.key.authored().is_some() {
                changed |= requests
                    .boxing(instance)
                    .map_err(|cause| lowering_error(root, cause))?;
            }
        }
        Ok(!changed)
    }
}

fn construction_error(error: TypeTransformError) -> MirLoweringError {
    match error {
        TypeTransformError::Cancelled => MirLoweringError::Cancelled,
        TypeTransformError::LimitExceeded => DefinitionReferenceError::LimitExceeded.into(),
        TypeTransformError::InvalidContract => {
            MirLoweringError::MissingBinding("concrete construction contract")
        }
    }
}
