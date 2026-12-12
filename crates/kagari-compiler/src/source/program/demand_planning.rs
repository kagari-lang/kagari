//! Close publication demands over lowered products, before candidate assembly.

use crate::source::{
    lower::{ModuleLoweringProducts, instances::MirLoweringOptions},
    program::{SourceProgramError, scheduler::ScheduledModule, update_requests::proof_catalog},
};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::{
    call_contracts::construction::ConstructionMethod,
    exec_types::ConcreteFunctionIdentity,
    updates::{
        BodyClassification, CallRequirement, DemandEnvelope, DemandRequests,
        demands::{Coverage, DemandBody, NativeClosure, Publication, expand_requests},
        limits::{Budget, UpdateError},
    },
};
use kagari_mir::{function::MirFunction, program::updates::edges::summarize_demands};
use kagari_types::ty::{NominalTy, Ty};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct DemandSummaries {
    modules: Vec<ModuleDemands>,
}

#[derive(Default)]
struct ModuleDemands {
    ordinary: Vec<DemandBody>,
    bridges: Vec<DemandBody>,
}

impl DemandSummaries {
    pub fn expand(
        &mut self,
        states: &[ScheduledModule<'_>],
        methods: &[ConstructionMethod],
        retained: &DemandEnvelope,
        options: &MirLoweringOptions,
        budget: &mut Budget<'_>,
    ) -> Result<DemandRequests, SourceProgramError> {
        self.modules
            .resize_with(states.len(), ModuleDemands::default);
        let mut bodies = Vec::new();
        let mut natives = Vec::new();
        let mut constructions = Vec::new();
        let mut layouts = Vec::new();
        let error = |error| SourceProgramError::Update {
            stage: "summarize lowered demands",
            error,
        };
        for (state, demands) in states.iter().zip(&mut self.modules) {
            budget.visit().map_err(error)?;
            let products = state.state.products();
            demands
                .extend(state.identity, &products, budget)
                .map_err(error)?;
            let mut seen_natives = HashSet::new();
            for import in products.native_targets {
                budget.visit().map_err(error)?;
                if seen_natives.insert(import) {
                    natives.push(NativeClosure::borrowed(state.identity, import));
                }
            }
            // Match final module order. Native requirements retain the full import,
            // so distinct witness environments are not merged by application ID.
            for body in demands.ordinary.iter().chain(&demands.bridges) {
                budget.visit().map_err(error)?;
                bodies.push((&body.requirement, &body.classification));
                for call in &body.requirement.calls {
                    budget.visit().map_err(error)?;
                    if let CallRequirement::Native(witness) = call
                        && seen_natives.insert(&witness.import)
                    {
                        natives.push(NativeClosure::borrowed(&witness.importer, &witness.import));
                    }
                }
            }
            for application in products.interface_instances {
                budget.visit().map_err(error)?;
                if application.arguments.iter().all(Ty::is_concrete) {
                    constructions.push(application.clone());
                }
            }
            collect_layouts(&products, &mut layouts, budget).map_err(error)?;
        }
        let proofs = proof_catalog(
            states.iter().map(|state| {
                let products = state.state.products();
                (state.identity, products.abi, products.enumerations)
            }),
            &options.cancel,
        )
        .map_err(|error| SourceProgramError::Update {
            stage: "prepare lowered demand proofs",
            error: error.into(),
        })?;
        expand_requests(
            retained,
            &Coverage {
                publication: Publication {
                    bodies,
                    targets: None,
                    selections: &[],
                },
                methods,
                constructions: &constructions,
                layouts: &layouts,
                natives: &natives,
            },
            &proofs,
            budget,
        )
        .map_err(|error| SourceProgramError::Update {
            stage: "expand retained requests",
            error,
        })
    }
}

impl ModuleDemands {
    fn extend(
        &mut self,
        importer: &ModuleIdentity,
        products: &ModuleLoweringProducts<'_>,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        if self.ordinary.len() == products.functions.len()
            && self.bridges.len() == products.bridge_functions.len()
        {
            return Ok(());
        }
        let mut classes = HashMap::new();
        for (origin, classification) in products.classifications {
            budget.visit()?;
            classes.insert(origin, classification);
        }
        for (bodies, functions) in [
            (&mut self.ordinary, products.functions),
            (&mut self.bridges, products.bridge_functions),
        ] {
            for function in &functions[bodies.len()..] {
                bodies.push(summarize(
                    importer,
                    function,
                    products.functions,
                    &classes,
                    budget,
                )?);
            }
        }
        Ok(())
    }
}

fn summarize(
    importer: &ModuleIdentity,
    function: &MirFunction,
    functions: &[MirFunction],
    classes: &HashMap<&ConcreteFunctionIdentity, &BodyClassification>,
    budget: &mut Budget<'_>,
) -> Result<DemandBody, UpdateError> {
    let classification = classes
        .get(&function.instance)
        .ok_or(UpdateError::InvalidEvidence)?;
    Ok(DemandBody {
        classification: (*classification).clone(),
        requirement: summarize_demands(
            importer,
            function,
            functions,
            |body| matches!(classes.get(body), Some(BodyClassification::Named(_))),
            budget,
        )?,
    })
}

fn collect_layouts(
    products: &ModuleLoweringProducts<'_>,
    layouts: &mut Vec<Ty>,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    for layout in products.structures {
        budget.visit()?;
        if layout.arguments.iter().all(Ty::is_concrete) {
            layouts.push(Ty::structure(NominalTy {
                declaration: layout.declaration.clone(),
                arguments: layout.arguments.clone(),
                associated_types: Default::default(),
            }));
        }
    }
    for layout in products.enumerations {
        budget.visit()?;
        if layout.arguments.iter().all(Ty::is_concrete) {
            layouts.push(Ty::enumeration(NominalTy {
                declaration: layout.declaration.clone(),
                arguments: layout.arguments.clone(),
                associated_types: Default::default(),
            }));
        }
    }
    Ok(())
}
