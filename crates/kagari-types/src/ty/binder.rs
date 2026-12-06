//! Scoped type parameter identities, independent of executable instances.
use crate::ty::substitution::TypeTransformError;
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};

/// Identity of the authored declaration that owns a parameter list.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BinderOwner {
    Authored(DefinitionId),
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

impl BinderOwner {
    /// Borrow the declaration identity only for an authored binder.
    pub fn authored(&self) -> Option<&DefinitionId> {
        match self {
            Self::Authored(id) => Some(id),
        }
    }

    /// Borrow the authored declaration's module or the generated template's placement.
    pub fn module(&self) -> &ModuleIdentity {
        match self {
            Self::Authored(id) => id.module(),
        }
    }

    /// Check bounded generic owner shape, not declaration or executable membership.
    pub fn within_limits(&self) -> bool {
        self.validate().is_ok()
    }

    /// Validate the owner shape without checking declaration membership or arity.
    pub fn validate(&self) -> Result<(), TypeTransformError> {
        let Self::Authored(id) = self;
        if id.within_path_limit() {
            Ok(())
        } else {
            Err(TypeTransformError::LimitExceeded)
        }
    }
}
