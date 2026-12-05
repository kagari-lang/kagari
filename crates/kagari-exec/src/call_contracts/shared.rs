//! A statically selected shared entry with caller-scoped type and operation arguments.
use crate::declarations::{callable::CallableImplementation, reference::ReferenceAccess};
use crate::{
    call_contracts::{
        construction::{evidence::ConstructionWitness, requirements::constructions_valid},
        generic::GenericBody,
        receiver::access_valid,
        witness::{OperationWitness, required_operations},
    },
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, bridges::ProtocolHelper, proofs::ProofCatalog,
    },
    native_import::callables::normalize_requirement,
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    callable::Signature,
    ty::{
        GenericBound, GenericParam, Ty,
        substitution::{TypeSubstitution, TypeTransformError},
        validation::types_in_scope,
    },
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SharedCall {
    /// Construction capabilities supplied independently of member operations.
    pub constructions: Vec<ConstructionWitness>,
    /// Native declaration loan fact; script shared bodies never acquire it.
    pub receiver_access: Option<ReferenceAccess>,
    pub instance: ConcreteFunctionIdentity,
    pub implementation: CallableImplementation,
    pub arguments: Vec<Ty>,
    pub signature: Signature,
    pub operations: Vec<OperationWitness>,
}

impl SharedCall {
    pub fn structurally_valid(
        &self,
        parameters: &[GenericParam],
        cancel: &CancellationToken,
    ) -> bool {
        access_valid(self.receiver_access, &self.signature.params)
            && (self.receiver_access.is_none()
                || matches!(self.implementation, CallableImplementation::Native(_)))
            && match self.instance.generated.as_deref() {
                None => !self.instance.declaration.is_root(),
                Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::SharedTuple { .. })) => {
                    self.implementation == CallableImplementation::Script
                        && self
                            .instance
                            .valid_placement(self.instance.declaration.module())
                }
                _ => false,
            }
            && self.instance.arguments.len() <= 4096
            && self.instance.arguments.iter().all(Ty::within_wire_limits)
            && !self.arguments.is_empty()
            && self.arguments.len() <= 4096
            && self.constructions.len() <= 4096
            && self
                .constructions
                .iter()
                .all(|witness| witness.structurally_valid(parameters, cancel))
            && self.operations.len() <= 4096
            && self.signature.params.len() <= 4096
            && matches!(
                self.implementation,
                CallableImplementation::Script | CallableImplementation::Native(_)
            )
            && types_in_scope(
                self.arguments
                    .iter()
                    .chain(&self.signature.params)
                    .chain([&self.signature.result]),
                parameters,
                cancel,
            )
            && self
                .operations
                .iter()
                .all(|operation| operation.structurally_valid(parameters))
    }

    pub fn check(
        &self,
        body: &GenericBody,
        signature: &Signature,
        catalog: &ProofCatalog<'_>,
        parameters: &[GenericParam],
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        if !self.structurally_valid(parameters, cancel)
            || !body.valid(&self.instance, cancel)
            || body.parameters.len() != self.arguments.len()
        {
            return Ok(false);
        }
        if let CallableImplementation::Native(ref binding) = self.implementation
            && catalog
                .native_declaration(self.instance.declaration.clone())
                .is_none_or(|declaration| {
                    !matches!(&declaration.function.implementation, CallableImplementation::Native(id) if id == binding)
                        || declaration.function.method_policy.receiver_access
                            != self.receiver_access
                })
        {
            return Ok(false);
        }
        let substitution = self.substitution(body);
        let normalize = |ty| catalog.normalize(&substitution.apply(ty, cancel)?, cancel);
        if signature
            .params
            .iter()
            .map(normalize)
            .collect::<Result<Vec<_>, _>>()?
            != self.signature.params
            || normalize(&signature.result)? != self.signature.result
        {
            return Ok(false);
        }
        let bounds = substitution.apply_bounds(&body.bounds, cancel)?;
        for bound in &bounds {
            if !catalog.constraints_hold(&bound.ty, &bound.constraints, assumptions, cancel)? {
                return Ok(false);
            }
        }
        if !constructions_valid(
            &self.constructions,
            &bounds,
            catalog,
            parameters,
            assumptions,
            cancel,
        )? {
            return Ok(false);
        }
        let required = required_operations(&bounds, &|id| catalog.trait_contract(id), cancel)?
            .iter()
            .map(|required| normalize_requirement(required, catalog, cancel))
            .collect::<Result<Vec<_>, _>>()?;
        let required = required
            .into_iter()
            .fold(Vec::new(), |mut unique, required| {
                if !unique.contains(&required) {
                    unique.push(required);
                }
                unique
            });
        if required.len() != self.operations.len()
            || required.iter().any(|required| {
                self.operations
                    .iter()
                    .filter(|operation| operation.requirement() == required)
                    .count()
                    != 1
            })
        {
            return Ok(false);
        }
        for operation in &self.operations {
            if !operation.valid(catalog, parameters, assumptions, cancel)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn substitution<'a>(&'a self, body: &'a GenericBody) -> TypeSubstitution<'a> {
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in body.parameters.iter().zip(&self.arguments) {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        substitution
    }
}

mod references;
