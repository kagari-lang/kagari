//! Declaration authority is independent of the supplied executable certificate.
use crate::function::MirModule;
use crate::program::updates::context::Context;
use kagari_base::cancellation::CancellationToken;
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, named::NamedContract},
    ids::FunctionRef,
    updates::{
        BodyClassification, BodyRecord, CurrentTarget, StaticInitializer,
        admission::Inventory,
        limits::{Budget, UpdateError},
    },
};
use std::collections::{HashMap, HashSet};

pub(super) struct Index<'a> {
    pub sources: Vec<DefinitionId>,
    pub bodies: Vec<ConcreteFunctionIdentity>,
    pub targets: Vec<CurrentTarget>,
    pub initializers: Vec<StaticInitializer>,
    constructions: Vec<&'a InterfaceTableApplication>,
}

impl Index<'_> {
    pub fn borrowed(&self) -> Inventory<'_> {
        Inventory {
            sources: &self.sources,
            bodies: &self.bodies,
            targets: &self.targets,
            initializers: &self.initializers,
            constructions: &self.constructions,
        }
    }
}

pub(super) fn collect<'a>(
    modules: &[&'a MirModule],
    bodies: &[BodyRecord],
    cancel: &CancellationToken,
    budget: &mut Budget<'_>,
) -> Result<Index<'a>, UpdateError> {
    let mut index = Index {
        sources: vec![],
        bodies: vec![],
        targets: vec![],
        initializers: vec![],
        constructions: vec![],
    };
    let extraction = Context::new(modules, cancel, budget)?;
    let mut body_index = HashMap::new();
    for body in bodies {
        budget.visit()?;
        if body_index.insert(&body.requirement.origin, body).is_some() {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    let mut sources = HashSet::new();
    for (module_index, module) in modules.iter().enumerate() {
        for application in &module.interface_instances {
            budget.visit()?;
            index.constructions.push(application);
        }
        for declaration in &module.abi.named_declarations {
            budget.visit()?;
            if !matches!(declaration.contract, NamedContract::Alias(_))
                && sources.insert(&declaration.declaration)
            {
                index.sources.push(declaration.declaration.clone());
            }
        }
        for slot in &module.module_slots {
            budget.visit()?;
            if slot.contract.supplier != module.identity {
                continue;
            }
            if sources.insert(&slot.contract.declaration) {
                index.sources.push(slot.contract.declaration.clone());
            }
            index.initializers.push(StaticInitializer {
                declaration: slot.contract.declaration.clone(),
            });
        }
        for function in &module.functions {
            budget.visit()?;
            index.bodies.push(function.instance.clone());
            if let Some(application) = extraction.named_application(&function.instance) {
                let body = body_index
                    .get(&function.instance)
                    .ok_or(UpdateError::InvalidEvidence)?;
                if body.classification != BodyClassification::Named(application.declaration.clone())
                {
                    return Err(UpdateError::InvalidEvidence);
                }
                index.targets.push(CurrentTarget {
                    application,
                    body: function.instance.clone(),
                    module: u32::try_from(module_index).map_err(|_| UpdateError::LimitExceeded)?,
                    function: FunctionRef::new(function.id.index()),
                });
            }
        }
    }
    // Source collectors use authored declaration order; executable module placement
    // does not define the order of static initializer identities.
    index
        .initializers
        .sort_by(|left, right| left.declaration.cmp(&right.declaration));
    Ok(index)
}
