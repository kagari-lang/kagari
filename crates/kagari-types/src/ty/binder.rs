//! Scoped type parameter identities, independent of executable instances.
pub mod wire;

use crate::{
    decode_limits::MAX_NESTED_RECORDS,
    language::{Protocol, comparison, requirements::HASH_METHOD},
    ty::substitution::TypeTransformError,
};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use serde::{Deserialize, Serialize};

/// Identity of an authored declaration's or generated tuple template's parameters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BinderOwner {
    Authored(DefinitionId),
    Tuple(Box<TupleBinder>),
}

/// The module is the generated template's placement, not the protocol's module.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TupleBinder {
    pub module: ModuleIdentity,
    pub protocol: TupleProtocol,
    pub arity: u32,
    pub role: TupleBinderRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TupleProtocol {
    PartialEq,
    Eq,
    Hash,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TupleBinderRole {
    Helper,
    Table,
    /// The exact reserved trait method implemented by the wrapper.
    Wrapper(DefinitionId),
}

impl BinderOwner {
    /// Borrow the declaration identity only for an authored binder.
    pub fn authored(&self) -> Option<&DefinitionId> {
        match self {
            Self::Authored(id) => Some(id),
            Self::Tuple(_) => None,
        }
    }

    /// Borrow the authored declaration's module or the generated template's placement.
    pub fn module(&self) -> &ModuleIdentity {
        match self {
            Self::Authored(id) => id.module(),
            Self::Tuple(tuple) => &tuple.module,
        }
    }

    /// Check bounded generic owner shape, not declaration or executable membership.
    pub fn within_limits(&self) -> bool {
        self.validate().is_ok()
    }

    pub(crate) fn validate(&self) -> Result<(), TypeTransformError> {
        let tuple = match self {
            Self::Authored(id) if id.within_path_limit() => return Ok(()),
            Self::Authored(_) => return Err(TypeTransformError::LimitExceeded),
            Self::Tuple(tuple) => tuple,
        };
        if !tuple.module.within_path_limit() || tuple.arity as usize > MAX_NESTED_RECORDS {
            return Err(TypeTransformError::LimitExceeded);
        }
        if tuple.arity == 0
            || match &tuple.role {
                TupleBinderRole::Table => false,
                TupleBinderRole::Helper => tuple.protocol == TupleProtocol::Eq,
                TupleBinderRole::Wrapper(member) => !tuple.protocol.matches_member(member),
            }
        {
            return Err(TypeTransformError::InvalidContract);
        }
        Ok(())
    }

    pub(crate) fn validate_position(&self, position: usize) -> Result<(), TypeTransformError> {
        if matches!(self, Self::Tuple(tuple) if position >= tuple.arity as usize) {
            return Err(TypeTransformError::InvalidContract);
        }
        Ok(())
    }
}

impl TupleProtocol {
    fn matches_member(self, member: &DefinitionId) -> bool {
        let (protocol, name) = match self {
            Self::PartialEq => (
                Protocol::PartialEq,
                comparison::operation(Protocol::PartialEq)
                    .expect("PartialEq has a comparison method")
                    .0,
            ),
            Self::Hash => (Protocol::Hash, HASH_METHOD),
            Self::Eq => return false,
        };
        member.parent().and_then(Protocol::from_definition) == Some(protocol)
            && member.kind() == Some(DefinitionKind::Method)
            && member.name() == Some(name)
            && member.occurrence() == Some(0)
    }
}

impl From<DefinitionId> for BinderOwner {
    fn from(id: DefinitionId) -> Self {
        Self::Authored(id)
    }
}

impl From<&DefinitionId> for BinderOwner {
    fn from(id: &DefinitionId) -> Self {
        id.clone().into()
    }
}

impl From<&BinderOwner> for BinderOwner {
    fn from(owner: &BinderOwner) -> Self {
        owner.clone()
    }
}
