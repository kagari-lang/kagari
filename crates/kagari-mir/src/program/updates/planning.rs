//! Append-only bodies keep planning edges valid through candidate assembly.

use crate::{
    function::{MirFunction, MirModule},
    program::updates::{CallDirectory, edges::collect_calls},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::{
    declarations::TypeDeclaration,
    updates::{BodyClassification, BodyRequirement, UpdateError, demands::DemandBody},
};

pub struct PlannedFunctions {
    owner: ModuleIdentity,
    functions: Vec<MirFunction>,
    bodies: Vec<DemandBody>,
    summarized: usize,
}

impl PlannedFunctions {
    pub fn new(owner: ModuleIdentity) -> Self {
        Self {
            owner,
            functions: Vec::new(),
            bodies: Vec::new(),
            summarized: 0,
        }
    }

    pub fn as_slice(&self) -> &[MirFunction] {
        &self.functions
    }

    pub fn push(&mut self, function: MirFunction, classification: BodyClassification) {
        self.bodies.push(DemandBody {
            classification,
            requirement: BodyRequirement {
                origin: function.instance.clone(),
                calls: Vec::new(),
            },
        });
        self.functions.push(function);
    }

    /// Local references resolve only to existing ordinary bodies. Appending
    /// more bodies cannot change a resolved index or its classification.
    pub fn summarize(&mut self, cancel: &CancellationToken) -> Result<(), UpdateError> {
        while self.summarized < self.functions.len() {
            cancel.check()?;
            let mut calls = CallDirectory::default();
            collect_calls(
                &self.owner,
                &self.functions[self.summarized],
                &self.functions,
                |index| {
                    matches!(
                        self.bodies[index].classification,
                        BodyClassification::Named(_)
                    )
                },
                cancel,
                &mut calls,
            )?;
            self.bodies[self.summarized].requirement.calls = calls.into_calls();
            self.summarized += 1;
        }
        Ok(())
    }

    pub fn summaries(&self) -> &[DemandBody] {
        &self.bodies[..self.summarized]
    }

    /// The module supplies only the final bridge suffix. Bridges have no
    /// transferable summary. Capture also re-encodes static recipes.
    pub fn freeze(mut self, mut module: MirModule) -> Result<PlannedModule, UpdateError> {
        if self.owner != module.identity {
            return Err(UpdateError::InvalidEvidence);
        }
        self.functions
            .try_reserve(module.functions.len())
            .map_err(|_| UpdateError::LimitExceeded)?;
        self.functions.append(&mut module.functions);
        module.functions = self.functions;
        self.bodies.truncate(self.summarized);
        Ok(PlannedModule {
            module,
            bodies: self.bodies,
        })
    }
}

/// Host bindings and dependencies do not participate in edge extraction.
pub struct PlannedModule {
    module: MirModule,
    bodies: Vec<DemandBody>,
}

impl PlannedModule {
    pub fn as_mir(&self) -> &MirModule {
        &self.module
    }

    pub fn dependencies_mut(&mut self) -> &mut Vec<ModuleIdentity> {
        &mut self.module.dependencies
    }

    pub fn set_external_types(&mut self, bindings: Vec<TypeDeclaration>) {
        self.module.external_types = bindings;
    }

    pub fn into_module(self) -> MirModule {
        self.module
    }

    pub(in crate::program) fn into_parts(self) -> (MirModule, Vec<DemandBody>) {
        (self.module, self.bodies)
    }
}
