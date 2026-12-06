//! Checked executable selections.
use crate::{frame::types::compatibility::TypeIdentity, module::ExecutableModule};
use kagari_bytecode::module::CallableTarget;
use kagari_types::{
    callable::Signature, language::operation::NativeCallableRequirement, ty::NominalTy,
};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) struct BoundOperation {
    pub(crate) receiver_identity: Arc<TypeIdentity>,
    pub(crate) requirement: NativeCallableRequirement,
    pub(crate) requirement_key: NativeCallableRequirement,
    pub(crate) associated_interface: NominalTy,
    /// Closed lookup key; lexical witness metadata above keeps its source scope.
    pub(crate) interface_key: NominalTy,
    pub(crate) slot: u32,
    pub(crate) owner: ExecutableModule,
    pub(crate) target: CallableTarget,
    pub(crate) signature: Signature,
}

impl BoundOperation {
    #[cfg(test)]
    pub(crate) fn matches_requirement(&self, required: &NativeCallableRequirement) -> bool {
        self.requirement_key.receiver == required.receiver
            && self.requirement_key.member == required.member
            && self.interface_key.satisfies(&required.interface)
            && self.requirement_key.arguments == required.arguments
    }
}
