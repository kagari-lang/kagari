//! Demand platform owners before routing cross-module specializations.
//! An unused Json module must never instantiate Vec<JsonValue> in an otherwise
//! independent Collections consumer. All checked declarations remain available.

use super::candidate::CandidateInputs;
use crate::source::admission::{CheckedCompilation, Platform};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_mir::program::updates::planning::PlannedModule;
use kagari_types::language::{Protocol, constructors::NativeTypeConstructor};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Default)]
pub(super) struct Requirements {
    platform: HashSet<ModuleIdentity>,
    dormant: HashSet<ModuleIdentity>,
    // Publication and implicit requirements in addition to actual MIR uses.
    edges: BTreeMap<ModuleIdentity, BTreeSet<ModuleIdentity>>,
}

impl Requirements {
    pub fn for_changes(program: &CheckedCompilation<'_>) -> Self {
        let mut result = Self::default();
        for source in program.modules() {
            let identity = source.source().module_identity();
            result.dormant.insert(identity.clone());
            if program.platform.includes(identity) {
                result.platform.insert(identity.clone());
            }
        }
        result.activate(program.root());
        result
    }

    pub fn new(inputs: &CandidateInputs<'_>) -> Result<Self, DefinitionReferenceError> {
        let cancel = &inputs.options.cancel;
        let root = inputs.root;
        let mut requirements = Self::default();
        let platform = &inputs.compilation.platform;
        for module in inputs.compilation.modules() {
            check_cancel(cancel)?;
            let id = module.source().module_identity();
            if platform.includes(id) {
                requirements.platform.insert(id.clone());
            }
        }
        if requirements.platform.is_empty() {
            return Ok(requirements);
        }
        requirements.dormant.clone_from(&requirements.platform);
        requirements.activate(root);

        // Only the synthetic root knows this is an image. Provider members
        // must have the same dependencies in a consumer or a larger image.
        if matches!(platform, Platform::Image) {
            for module in inputs.compilation.modules() {
                check_cancel(cancel)?;
                requirements.edge(root, module.source().module_identity());
            }
        }
        for initializer in &inputs.sources.initializers {
            check_cancel(cancel)?;
            requirements.edge(root, initializer.declaration.module());
        }
        for id in inputs.exports.namespaces.keys() {
            check_cancel(cancel)?;
            requirements.edge(root, id);
        }
        requirements.evidence(root, inputs.exports, cancel)?;
        requirements.evidence(root, inputs.retained, cancel)?;
        if let Some(published) = inputs.published {
            for ty in &published.layouts {
                requirements.evidence(root, ty, cancel)?;
            }
            for import in &published.imports {
                requirements.edge(root, &import.importer);
                requirements.evidence(root, &import.instance, cancel)?;
            }
            for (module, dispatch) in &published.dispatch {
                requirements.edge(root, module);
                requirements.evidence(root, &dispatch.receiver, cancel)?;
                requirements.evidence(root, &dispatch.view, cancel)?;
            }
        }
        for source in &inputs.sources.sources {
            // Ordinary provenance has no executable edges. Static expressions
            // preserve resolutions even when their instructions disappear.
            if !source.inputs.is_empty() || !source.calls.is_empty() {
                requirements.evidence(source.declaration.module(), source, cancel)?;
            }
        }
        Ok(requirements)
    }

    pub fn dormant(&self, owner: &ModuleIdentity) -> bool {
        self.dormant.contains(owner)
    }

    pub fn activate(&mut self, owner: &ModuleIdentity) {
        self.dormant.remove(owner);
    }

    pub fn edge(&mut self, owner: &ModuleIdentity, target: &ModuleIdentity) {
        if target != owner && self.platform.contains(target) {
            self.activate(target);
            self.edges
                .entry(owner.clone())
                .or_default()
                .insert(target.clone());
        }
    }

    pub fn evidence(
        &mut self,
        owner: &ModuleIdentity,
        record: &impl DefinitionReferences,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        record.visit_definition_ids(
            &mut |id| {
                self.edge(owner, id.module());
                Ok(())
            },
            cancel,
        )
    }

    pub fn declaration(
        &mut self,
        owner: &ModuleIdentity,
        abi: &impl DefinitionReferences,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        // Builtin formatting erases its String result to a scalar. The checked
        // protocol still needs the declaration that authorizes that result.
        if [Protocol::Display, Protocol::Debug]
            .into_iter()
            .any(|protocol| protocol.definition().module() == owner)
        {
            self.edge(owner, NativeTypeConstructor::String.declaration().module());
        }
        self.observe(abi, cancel)
    }

    pub fn observe(
        &mut self,
        product: &impl DefinitionReferences,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        if self.dormant.is_empty() {
            return Ok(());
        }
        product.visit_definition_ids(
            &mut |id| {
                self.activate(id.module());
                Ok(())
            },
            cancel,
        )
    }

    pub fn attach(&mut self, module: &mut PlannedModule) {
        // Replace source visibility with supplementary executable edges.
        // Trait completion will also scan the frozen MIR and order this set.
        module
            .dependencies_mut()
            .retain(|id| !self.platform.contains(id));
        if let Some(additional) = self.edges.remove(&module.as_mir().identity) {
            module.dependencies_mut().extend(additional);
        }
    }
}
