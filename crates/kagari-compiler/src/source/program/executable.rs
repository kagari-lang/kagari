//! Demand platform owners before routing cross-module specializations.
//! An unused Json module must never instantiate Vec<JsonValue> in an otherwise
//! independent Collections consumer. All checked declarations remain available.

use super::candidate::CandidateInputs;
use crate::source::admission::{CheckedCompilation, Platform};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_exec::declarations::collection::CollectionDemand;
use kagari_mir::function::MirModule;
use kagari_sema::aggregates::CatalogView;
use kagari_types::language::{Protocol, constructors::NativeTypeConstructor};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    mem,
};

#[derive(Default)]
pub(super) struct Requirements<'a> {
    platform: HashSet<ModuleIdentity>,
    dormant: HashSet<ModuleIdentity>,
    activated: Vec<ModuleIdentity>,
    declarations: Option<Declarations<'a>>,
    // Publication and implicit requirements in addition to actual MIR uses.
    edges: BTreeMap<ModuleIdentity, BTreeSet<ModuleIdentity>>,
}

// Delta lowering follows references to authored owners, including those
// discovered by later bodies or by a newly projected signature.
struct Declarations<'a> {
    program: &'a CheckedCompilation<'a>,
    active: HashSet<ModuleIdentity>,
    seen: HashSet<DefinitionId>,
    pending: BTreeMap<ModuleIdentity, Vec<DefinitionId>>,
}

impl<'a> Requirements<'a> {
    pub fn for_changes(program: &'a CheckedCompilation<'a>) -> Self {
        let mut result = Self {
            declarations: Some(Declarations {
                program,
                active: HashSet::new(),
                seen: HashSet::new(),
                pending: BTreeMap::new(),
            }),
            ..Self::default()
        };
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
            } else {
                requirements.activated.push(id.clone());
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
        requirements.evidence(root, &inputs.exports, cancel)?;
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
        match &self.declarations {
            Some(delta) => {
                !delta.active.contains(owner) && delta.program.module_index(owner).is_some()
            }
            None => self.dormant.contains(owner),
        }
    }

    pub fn activate(&mut self, owner: &ModuleIdentity) {
        let added = match &mut self.declarations {
            Some(delta) => {
                !delta.active.contains(owner)
                    && delta.program.module_index(owner).is_some()
                    && delta.active.insert(owner.clone())
            }
            None => self.dormant.remove(owner),
        };
        if added {
            self.activated.push(owner.clone());
        }
    }

    pub fn next_owner(&mut self) -> Option<ModuleIdentity> {
        self.activated.pop()
    }

    // The record can be the only caller of the conversion pair. Resolve
    // against the provider's public contracts in the same discovery batch.
    pub fn collection(
        &mut self,
        demand: &CollectionDemand,
        catalog: &CatalogView<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        if self.declarations.is_none() {
            return Ok(());
        }
        self.observe(&demand.collection, cancel)?;
        for method in catalog.inherent_methods_for(&demand.collection, cancel) {
            let id = &method
                .map_err(|_| DefinitionReferenceError::Cancelled)?
                .declaration;
            if id.module() == demand.provider()
                && matches!(
                    id.name(),
                    Some(CollectionDemand::CONSTRUCTOR | CollectionDemand::EXPORTER)
                )
            {
                self.require(id);
            }
        }
        Ok(())
    }

    pub fn has_pending(&self) -> bool {
        !self.activated.is_empty()
            || self
                .declarations
                .as_ref()
                .is_some_and(|d| !d.pending.is_empty())
    }

    pub fn take_declarations(&mut self) -> Option<BTreeMap<ModuleIdentity, Vec<DefinitionId>>> {
        self.declarations
            .as_mut()
            .map(|d| mem::take(&mut d.pending))
    }

    pub fn require(&mut self, id: &DefinitionId) {
        self.activate(id.module());
        self.reference(id);
    }

    fn reference(&mut self, mut id: &DefinitionId) {
        let Some(work) = &mut self.declarations else {
            return;
        };
        while id.depth() > 1 {
            id = id.parent().expect("non-root definition");
        }
        if matches!(
            id.kind(),
            Some(
                DefinitionKind::Impl
                    | DefinitionKind::Trait
                    | DefinitionKind::Struct
                    | DefinitionKind::Enum
                    | DefinitionKind::NativeType
                    | DefinitionKind::TypeAlias
                    | DefinitionKind::Const
            )
        ) && work.program.module_index(id.module()).is_some()
            && work.seen.insert(id.clone())
        {
            work.pending
                .entry(id.module().clone())
                .or_default()
                .push(id.clone());
            self.activate(id.module());
        }
    }

    fn platform(&self, owner: &ModuleIdentity) -> bool {
        match &self.declarations {
            Some(delta) => delta.program.platform.includes(owner),
            None => self.platform.contains(owner),
        }
    }

    pub fn edge(&mut self, owner: &ModuleIdentity, target: &ModuleIdentity) {
        if target != owner && self.platform(target) {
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
                self.reference(id);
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
        if self.declarations.is_none() && self.dormant.is_empty() {
            return Ok(());
        }
        product.visit_definition_ids(
            &mut |id| {
                self.require(id);
                Ok(())
            },
            cancel,
        )
    }

    pub fn attach(&mut self, module: &mut MirModule) {
        // Replace source visibility with supplementary executable edges.
        // Trait completion will also scan the frozen MIR and order this set.
        module.dependencies.retain(|id| !self.platform(id));
        if let Some(additional) = self.edges.remove(&module.identity) {
            module.dependencies.extend(additional);
        }
    }
}
