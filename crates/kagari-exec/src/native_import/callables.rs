//! Declared native dependencies and their concrete checked trait-member targets.
use crate::declarations::callable::CallableImplementation;
use crate::{
    effects::EffectSet,
    exec_types::{ConcreteFunctionIdentity, proofs::ProofCatalog},
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_types::{
    callable::Signature,
    language::{Protocol, operation::NativeCallableRequirement},
    ty::{Ty, substitution::TypeTransformError},
};
use serde::{Deserialize, Serialize};

pub fn normalize_requirement(
    requirement: &NativeCallableRequirement,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<NativeCallableRequirement, TypeTransformError> {
    let Ty::Trait(mut interface) =
        catalog.normalize(&Ty::Trait(requirement.interface.clone()), cancel)?
    else {
        return Err(TypeTransformError::InvalidContract);
    };
    let receiver = catalog.normalize(&requirement.receiver, cancel)?;
    if matches!(receiver, Ty::Trait(_))
        && Protocol::from_definition(&interface.declaration).is_some_and(Protocol::iteration)
    {
        for name in ["Item", "Iter"] {
            if name == "Iter"
                && Protocol::from_definition(&interface.declaration) != Some(Protocol::Iterable)
            {
                continue;
            }
            let member = (interface.declaration)
                .child(DefinitionKind::AssociatedType, name, 0)
                .ok()
                .ok_or(TypeTransformError::InvalidContract)?;
            if !interface.associated_types.contains_key(&member) {
                let output = catalog.normalize(
                    &Ty::Projection {
                        receiver: Box::new(receiver.clone()),
                        interface: Box::new(interface.clone()),
                        member: member.clone(),
                        arguments: vec![],
                    },
                    cancel,
                )?;
                interface.associated_types.insert(member, output);
            }
        }
    }
    interface.remove_identity_outputs(&receiver);
    Ok(NativeCallableRequirement {
        receiver,
        interface,
        member: requirement.member.clone(),
        arguments: requirement
            .arguments
            .iter()
            .map(|ty| catalog.normalize(ty, cancel))
            .collect::<Result<_, _>>()?,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NativeCallableOrigin {
    Implementation,
    /// A checked language protocol is materialized as an ordinary function.
    ProtocolAdapter,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NativeCallableApplication {
    pub origin: NativeCallableOrigin,
    pub requirement: NativeCallableRequirement,
    pub instance: ConcreteFunctionIdentity,
    pub implementation: CallableImplementation,
    pub signature: Signature,
    /// A common conservative callback boundary, checked independently of claims.
    pub effects: EffectSet,
}

mod references;
