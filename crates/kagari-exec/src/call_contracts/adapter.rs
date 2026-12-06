//! Structural protocol operations supplied through ordinary shared call contracts.

use crate::declarations::callable::CallableImplementation;
use crate::exec_types::named::correspondence::normalization::{
    DefinitionNormalization, NormalizeDefinitions,
};
use crate::{
    call_contracts::{generic::GenericBody, shared::SharedCall},
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, bridges::ProtocolHelper, proofs::ProofCatalog,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_types::{
    callable::Signature,
    language::{Protocol, adapter::adapter_contract, operation::NativeCallableRequirement},
    ty::{
        GenericBound, GenericParam, Ty, TyKind,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
        substitution::TypeTransformError,
    },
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
        let TyKind::Tuple(items) = self.requirement.receiver.kind() else {
            return None;
        };
        let (kind, signature) = adapter_contract(&self.requirement)?;
        let owner = tuple_helper_binder(&self.call.instance, kind, items.len())?;
        if self.call.implementation != CallableImplementation::Script
            || self.call.arguments != *items
            || self.call.signature != signature
        {
            return None;
        }
        let parameters: Vec<_> = (0..items.len())
            .map(|position| GenericParam {
                owner: owner.clone(),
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
            receiver: Ty::tuple(parameters.iter().map(GenericParam::as_type).collect()),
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

/// Derive the helper binder from the exact terminal executable placement.
pub(crate) fn tuple_helper_binder(
    identity: &ConcreteFunctionIdentity,
    protocol: Protocol,
    arity: usize,
) -> Option<BinderOwner> {
    let tuple_protocol = match protocol {
        Protocol::PartialEq => TupleProtocol::PartialEq,
        Protocol::Hash => TupleProtocol::Hash,
        _ => return None,
    };
    let module = identity.declaration.module();
    let Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::SharedTuple {
        protocol,
        arity: keyed_arity,
    })) = identity.generated.as_deref()
    else {
        return None;
    };
    if !identity.valid_placement(module)
        || *protocol != tuple_protocol
        || keyed_arity.get() as usize != arity
    {
        return None;
    }
    let owner = BinderOwner::Tuple(Box::new(TupleBinder {
        module: module.clone(),
        protocol: tuple_protocol,
        arity: keyed_arity.get(),
        role: TupleBinderRole::Helper,
    }));
    owner.within_limits().then_some(owner)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slots::protocol_adapter_valid;
    use kagari_base::identity::{DefinitionKind, ModuleIdentity};
    use kagari_types::{scalar::BuiltinType, ty::NominalTy};

    #[test]
    fn shared_tuple_helper_rejects_a_structurally_valid_wrapper_binder() {
        let module = ModuleIdentity::single_file("tuple-helper.kgr");
        let placement = DefinitionId::root(module.clone()).unwrap();
        let hash = Protocol::Hash.definition();
        let member = hash.child(DefinitionKind::Method, "hash", 0).unwrap();
        let receiver = Ty::tuple(vec![Ty::builtin(BuiltinType::I32)]);
        let required = NativeCallableRequirement {
            receiver: receiver.clone(),
            interface: NominalTy {
                declaration: hash,
                arguments: vec![],
                associated_types: Default::default(),
            },
            member: member.clone(),
            arguments: vec![],
        };
        let witness = SharedAdapterWitness {
            requirement: required.clone(),
            call: SharedCall {
                constructions: vec![],
                receiver_access: None,
                instance: ConcreteFunctionIdentity {
                    generated: Some(
                        GeneratedEntry::ProtocolHelper(ProtocolHelper::SharedTuple {
                            protocol: TupleProtocol::Hash,
                            arity: 1.try_into().unwrap(),
                        })
                        .into(),
                    ),
                    declaration: placement,
                    arguments: vec![],
                },
                implementation: CallableImplementation::Script,
                arguments: vec![Ty::builtin(BuiltinType::I32)],
                signature: Signature {
                    params: vec![receiver],
                    result: Ty::builtin(BuiltinType::I64),
                },
                operations: vec![],
            },
        };
        let (body, template, signature) = witness.template().unwrap();
        let tuple = TupleBinder {
            module,
            protocol: TupleProtocol::Hash,
            arity: 1,
            role: TupleBinderRole::Helper,
        };
        assert_eq!(
            body.parameters[0].owner,
            BinderOwner::Tuple(Box::new(tuple.clone()))
        );
        let identity = &witness.call.instance;
        let valid =
            |body: &GenericBody, template: &NativeCallableRequirement, signature: Signature| {
                protocol_adapter_valid(
                    Some(template),
                    Some(body),
                    &signature.params.into_iter().enumerate().collect(),
                    Some(&signature.result),
                    Some(identity),
                )
            };
        assert!(valid(&body, &template, signature));

        let parameter = GenericParam {
            owner: BinderOwner::Tuple(Box::new(TupleBinder {
                role: TupleBinderRole::Wrapper(member),
                ..tuple
            })),
            position: 0,
        };
        let forged = GenericBody {
            bounds: vec![GenericBound {
                ty: parameter.as_type(),
                constraints: vec![template.interface.clone()],
            }],
            parameters: vec![parameter.clone()],
        };
        let forged_template = NativeCallableRequirement {
            receiver: Ty::tuple(vec![parameter.as_type()]),
            ..template
        };
        let (_, forged_signature) = adapter_contract(&forged_template).unwrap();
        assert!(forged.valid(identity, &CancellationToken::default()));
        assert!(!valid(&forged, &forged_template, forged_signature));
    }
}
