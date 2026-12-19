//! Declared native dependencies and their concrete checked trait-member targets.
use crate::declarations::callable::CallableImplementation;
use crate::{
    effects::EffectSet,
    exec_types::{ConcreteFunctionIdentity, GeneratedEntry, bridges::ProtocolHelper},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    ty::{Ty, validation::types_in_scope},
};
use serde::{Deserialize, Serialize};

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

impl NativeCallableApplication {
    pub fn structurally_valid(&self) -> bool {
        self.structurally_valid_with(&CancellationToken::default())
    }

    pub(crate) fn structurally_valid_with(&self, cancel: &CancellationToken) -> bool {
        let valid = |ty: &Ty| types_in_scope([ty], &[], cancel);
        self.effects == EffectSet::native_call()
            && match (&self.origin, self.instance.generated.as_deref()) {
                (NativeCallableOrigin::Implementation, None) => {
                    !self.instance.declaration.is_root()
                }
                (
                    NativeCallableOrigin::ProtocolAdapter,
                    Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                        receiver,
                        protocol,
                        ..
                    })),
                ) => {
                    receiver == &self.requirement.receiver
                        && protocol.definition() == self.requirement.interface.declaration
                        && self.implementation == CallableImplementation::Script
                        && self
                            .instance
                            .valid_placement(self.instance.declaration.module())
                }
                _ => false,
            }
            && self.instance.arguments.len() <= 4096
            && self.instance.arguments.iter().all(valid)
            && !(self.requirement.member).is_root()
            && self.requirement.arguments.len() <= 4096
            && self.requirement.arguments.iter().all(valid)
            && valid(&self.requirement.receiver)
            && valid(&Ty::interface(self.requirement.interface.clone()))
            && self.signature.params.len() <= 4096
            && self.signature.params.iter().all(valid)
            && valid(&self.signature.result)
            && match &self.implementation {
                CallableImplementation::Script => true,
                CallableImplementation::Native(binding) => !(binding).is_root(),
                CallableImplementation::Required => false,
            }
    }
}

mod references;
