//! Declaration authority is independent of the supplied executable certificate.
use crate::program::updates::context::Context;
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, named::NamedContract},
    ids::FunctionRef,
    updates::{CurrentTarget, StaticInitializer, UpdateError, admission::Inventory},
};
use std::collections::HashSet;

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

pub(super) fn collect<'a>(context: &Context<'a>) -> Result<Index<'a>, UpdateError> {
    let cancel = context.cancel;
    let mut index = Index {
        sources: vec![],
        bodies: vec![],
        targets: vec![],
        initializers: vec![],
        constructions: vec![],
    };
    let mut sources = HashSet::new();
    for (module_index, module) in context.modules.iter().enumerate() {
        for application in &module.interface_instances {
            cancel.check()?;
            index.constructions.push(application);
        }
        for declaration in &module.abi.named_declarations {
            cancel.check()?;
            if !matches!(declaration.contract, NamedContract::Alias(_))
                && sources.insert(&declaration.declaration)
            {
                index.sources.push(declaration.declaration.clone());
            }
        }
        for slot in &module.module_slots {
            cancel.check()?;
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
            cancel.check()?;
            index.bodies.push(function.instance.clone());
            if let Some(application) = context.named_application(&function.instance) {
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
