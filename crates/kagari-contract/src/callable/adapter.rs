//! Structural protocol operations supplied through ordinary shared call contracts.
use crate::types::identity::last_segment;
use crate::types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions,
};
use crate::{
    callable::{generic::GenericBody, shared::SharedCall},
    types::proofs::ProofCatalog,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_types::{
    callable::{CallableImplementation, Signature},
    declaration::requirement::NativeCallableRequirement,
    language::{Protocol, adapter::adapter_contract},
    ty::{GenericBound, GenericParam, Ty, substitution::TypeTransformError},
};

/// A tuple operation composed from independently checked element operations.
/// The shared body owns traversal; the call retains each argument's supplying scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SharedAdapterWitness {
    pub requirement: NativeCallableRequirement,
    pub call: SharedCall,
}

impl SharedAdapterWitness {
    /// Recover the exact generic adapter contract, without selecting implementations.
    pub fn template(&self) -> Option<(GenericBody, NativeCallableRequirement, Signature)> {
        let Ty::Tuple(items) = &self.requirement.receiver else {
            return None;
        };
        let (kind, signature) = adapter_contract(&self.requirement)?;
        if items.is_empty()
            || items.len() > 4096
            || !matches!(kind, Protocol::PartialEq | Protocol::Hash)
            || self.call.implementation != CallableImplementation::Script
            || self.call.arguments != *items
            || self.call.signature != signature
            || !self.call.instance.arguments.is_empty()
            || !{
                let view = &self.call.instance.declaration;
                view.depth() == 1
                    && last_segment(view).is_some_and(|part| {
                        part.kind == DefinitionKind::Function
                            && part.name == format!("$derived_tuple_{}", kind.name())
                            && part.occurrence as usize == items.len()
                    })
            }
        {
            return None;
        }
        let parameters: Vec<_> = (0..items.len())
            .map(|position| GenericParam {
                owner: self.call.instance.declaration.clone(),
                position,
            })
            .collect();
        let bounds = parameters
            .iter()
            .map(|parameter| GenericBound {
                ty: parameter.as_type(),
                constraints: vec![self.requirement.interface.clone()],
            })
            .collect();
        let required = NativeCallableRequirement {
            receiver: Ty::Tuple(parameters.iter().map(GenericParam::as_type).collect()),
            ..self.requirement.clone()
        };
        let (_, signature) = adapter_contract(&required)?;
        Some((GenericBody { parameters, bounds }, required, signature))
    }

    pub fn valid(
        &self,
        catalog: &ProofCatalog<'_>,
        parameters: &[GenericParam],
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        let Some((body, required, signature)) = self.template() else {
            return Ok(false);
        };
        Ok(catalog
            .implicit_callable_signature(&required, &body.bounds, cancel)?
            .as_ref()
            == Some(&signature)
            && self
                .call
                .check(&body, &signature, catalog, parameters, assumptions, cancel)?)
    }
}

impl NormalizeDefinitions for SharedAdapterWitness {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(Self {
            requirement: self.requirement.normalize_definitions(mapper)?,
            call: self.call.normalize_definitions(mapper)?,
        })
    }
}

impl DefinitionReferences for SharedAdapterWitness {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.requirement.visit_definition_ids(visit, cancel)?;
        self.call.visit_definition_ids(visit, cancel)
    }
}
