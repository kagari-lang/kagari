use crate::exec_types::{
    ConcreteFunctionIdentity,
    named::{
        AliasContract, FunctionOrigin, ImplementationContract, NamedContract, NamedDeclaration,
        correspondence::normalization::{DefinitionNormalization, NormalizeDefinitions},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl<P: NormalizeDefinitions> NormalizeDefinitions for FunctionOrigin<P> {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            placement: self.placement.normalize_definitions(mapper)?,
            authored: mapper.reference(&self.authored)?,
        })
    }
}

impl DefinitionReferences for FunctionOrigin {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.placement)?;
        visit(&self.authored)
    }
}

impl NormalizeDefinitions for NamedDeclaration {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        Ok(Self {
            declaration: mapper.reference(&self.declaration)?,
            visibility: self.visibility,
            ambiguous_local_body: self.ambiguous_local_body.clone(),
            contract: self.contract.normalize_definitions(mapper)?,
        })
    }
}

impl DefinitionReferences for FunctionOrigin<ConcreteFunctionIdentity> {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.placement.visit_definition_ids(visit, cancel)?;
        visit(&self.authored)
    }
}

impl DefinitionReferences for NamedDeclaration {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.declaration)?;
        self.contract.visit_definition_ids(visit, cancel)
    }
}

impl NormalizeDefinitions for NamedContract {
    fn normalize_definitions(
        &self,
        mapper: &mut DefinitionNormalization<'_>,
    ) -> Result<Self, DefinitionReferenceError> {
        mapper.check()?;
        Ok(match self {
            Self::Function(value) => Self::Function(value.normalize_definitions(mapper)?),
            Self::Constant(value) => Self::Constant(value.normalize_definitions(mapper)?),
            Self::Alias(value) => Self::Alias(AliasContract {
                name: value.name.clone(),
                generic_params: value.generic_params.normalize_definitions(mapper)?,
                bounds: value.bounds.normalize_definitions(mapper)?,
                target: value.target.normalize_definitions(mapper)?,
            }),
            Self::Implementation(value) => Self::Implementation(ImplementationContract {
                generic_params: value.generic_params.normalize_definitions(mapper)?,
                bounds: value.bounds.normalize_definitions(mapper)?,
                receiver: value.receiver.normalize_definitions(mapper)?,
                trait_type: value
                    .trait_type
                    .as_ref()
                    .map(|ty| ty.normalize_definitions(mapper))
                    .transpose()?,
            }),
        })
    }
}

impl DefinitionReferences for NamedContract {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Function(value) => value.visit_definition_ids(visit, cancel),
            Self::Constant(value) => value.visit_definition_ids(visit, cancel),
            Self::Alias(value) => {
                value.generic_params.visit_definition_ids(visit, cancel)?;
                value.bounds.visit_definition_ids(visit, cancel)?;
                value.target.visit_definition_ids(visit, cancel)
            }
            Self::Implementation(value) => {
                value.generic_params.visit_definition_ids(visit, cancel)?;
                value.bounds.visit_definition_ids(visit, cancel)?;
                value.receiver.visit_definition_ids(visit, cancel)?;
                if let Some(ty) = &value.trait_type {
                    ty.visit_definition_ids(visit, cancel)?;
                }
                Ok(())
            }
        }
    }
}
