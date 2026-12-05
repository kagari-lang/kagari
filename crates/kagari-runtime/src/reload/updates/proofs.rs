//! Candidate-owned proof contracts projected from independently verified bytecode.
use kagari_bytecode::module::BytecodeModule;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_contract::declarations::NativeDeclaration;
use kagari_contract::{
    layout::EnumLayout,
    types::named::correspondence::normalization::{DefinitionNormalization, NormalizeDefinitions},
    types::{
        InterfaceTable, PublicItem, TraitContract,
        proofs::{ProofCatalog, implementation::Implementation},
    },
};
use kagari_types::ty::substitution::TypeTransformError;

/// Own only portable contract records; proof searches remain in the shared catalog.
#[derive(Debug)]
pub(super) struct ProofFacts {
    interfaces: Vec<InterfaceTable>,
    enumerations: Vec<EnumLayout>,
    traits: Vec<TraitContract>,
    natives: Vec<NativeDeclaration>,
}

impl ProofFacts {
    pub(super) fn from_checked(modules: &[BytecodeModule]) -> Self {
        let mut facts = Self {
            interfaces: Vec::new(),
            enumerations: Vec::new(),
            traits: Vec::new(),
            natives: Vec::new(),
        };
        for module in modules {
            facts
                .enumerations
                .extend(module.enumerations.iter().cloned());
            facts.traits.extend(module.trait_contracts.iter().cloned());
            facts
                .natives
                .extend(module.native_declarations.iter().cloned());
            for item in &module.public_items {
                match item {
                    PublicItem::InterfaceTable(table) => {
                        facts.interfaces.push(table.as_ref().clone())
                    }
                    PublicItem::Trait(abi) => {
                        let root = DefinitionId::root(module.identity.clone())
                            .expect("verified public trait module identity");
                        let declaration = root
                            .child(DefinitionKind::Trait, &abi.name, 0)
                            .expect("verified public trait declaration identity");
                        facts.traits.push(TraitContract {
                            declaration,
                            abi: abi.clone(),
                        });
                    }
                    _ => {}
                }
            }
        }
        facts
    }

    pub(super) fn catalog(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ProofCatalog<'_>, TypeTransformError> {
        ProofCatalog::new(
            self.interfaces
                .iter()
                .map(Implementation::Interface)
                .collect(),
            &self.enumerations,
            self.traits
                .iter()
                .map(|record| (record.declaration.clone(), &record.abi)),
            &self.natives,
            cancel,
        )
    }
}

impl DefinitionReferences for ProofFacts {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.interfaces.visit_definition_ids(visit, cancel)?;
        self.enumerations.visit_definition_ids(visit, cancel)?;
        self.traits.visit_definition_ids(visit, cancel)?;
        self.natives.visit_definition_ids(visit, cancel)
    }
}

impl NormalizeDefinitions for ProofFacts {
    fn normalize_definitions(
        &self,
        normalization: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            interfaces: self.interfaces.normalize_definitions(normalization)?,
            enumerations: self.enumerations.normalize_definitions(normalization)?,
            traits: self.traits.normalize_definitions(normalization)?,
            natives: self.natives.normalize_definitions(normalization)?,
        })
    }
}
