//! Owned projection of the backend's checked construction catalog, not a resolver.
use crate::reload::updates::proofs::ProofFacts;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};
use kagari_bytecode::module::BytecodeModule;
use kagari_exec::{
    call_contracts::construction::ConstructionMethod,
    exec_types::{
        InterfaceTableApplication,
        named::correspondence::normalization::{DefinitionNormalization, NormalizeDefinitions},
    },
    updates::{
        NativeWitness,
        demands::{Coverage, NativeClosure},
    },
};
use kagari_types::ty::Ty;
use std::fmt;
pub(crate) struct CoverageFacts {
    pub(super) methods: Vec<ConstructionMethod>,
    pub(super) constructions: Vec<InterfaceTableApplication>,
    pub(super) layouts: Vec<Ty>,
    natives: Vec<NativeWitness>,
    pub(super) proofs: ProofFacts,
}

impl fmt::Debug for CoverageFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoverageFacts")
            .field("methods", &self.methods.len())
            .field("constructions", &self.constructions)
            .field("layouts", &self.layouts)
            .field("natives", &self.natives)
            .field("proofs", &self.proofs)
            .finish()
    }
}

impl CoverageFacts {
    pub(crate) fn from_checked(coverage: Coverage<'_>, modules: &[BytecodeModule]) -> Self {
        Self {
            methods: coverage
                .methods
                .iter()
                .map(|method| ConstructionMethod {
                    interface: method.interface.clone(),
                    receiver: method.receiver.clone(),
                    slot: method.slot,
                    body: method.body.clone(),
                    parameters: method.parameters.clone(),
                    arguments: method.arguments.clone(),
                })
                .collect(),
            constructions: coverage.constructions.to_vec(),
            layouts: coverage.layouts.to_vec(),
            natives: modules
                .iter()
                .flat_map(|module| {
                    module
                        .native_imports
                        .iter()
                        .map(|import| NativeWitness::new(&module.identity, import.clone()))
                })
                .collect(),
            proofs: ProofFacts::from_checked(modules),
        }
    }

    pub(super) fn natives(&self) -> Vec<NativeClosure<'_>> {
        self.natives
            .iter()
            // Existing effects and callback lists do not prove a closed native boundary.
            .map(|witness| NativeClosure::borrowed(&witness.importer, &witness.import))
            .collect()
    }
}

impl DefinitionReferences for CoverageFacts {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        for method in &self.methods {
            check_cancel(cancel)?;
            method.interface.visit_definition_ids(visit, cancel)?;
            method.receiver.visit_definition_ids(visit, cancel)?;
            method.body.visit_definition_ids(visit, cancel)?;
            method.parameters.visit_definition_ids(visit, cancel)?;
            method.arguments.visit_definition_ids(visit, cancel)?;
        }
        self.constructions.visit_definition_ids(visit, cancel)?;
        self.layouts.visit_definition_ids(visit, cancel)?;
        self.natives.visit_definition_ids(visit, cancel)?;
        self.proofs.visit_definition_ids(visit, cancel)
    }
}

impl NormalizeDefinitions for CoverageFacts {
    fn normalize_definitions(
        &self,
        normalization: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        let methods = self
            .methods
            .iter()
            .map(|method| {
                normalization.check()?;
                Ok(ConstructionMethod {
                    interface: method.interface.normalize_definitions(normalization)?,
                    receiver: method.receiver.normalize_definitions(normalization)?,
                    slot: method.slot,
                    body: method.body.normalize_definitions(normalization)?,
                    parameters: method.parameters.normalize_definitions(normalization)?,
                    arguments: method.arguments.normalize_definitions(normalization)?,
                })
            })
            .collect::<Result<_, DefinitionReferenceError>>()?;
        Ok(Self {
            methods,
            constructions: self.constructions.normalize_definitions(normalization)?,
            layouts: self.layouts.normalize_definitions(normalization)?,
            natives: self.natives.normalize_definitions(normalization)?,
            proofs: self.proofs.normalize_definitions(normalization)?,
        })
    }
}
