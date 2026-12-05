//! Scoped type parameter identities, independent of executable instances.
use crate::{
    language::{Protocol, comparison, requirements::HASH_METHOD},
    ty::substitution::TypeTransformError,
};
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use serde::{Deserialize, Serialize};

const MAX_TUPLE_BINDER_ARITY: u32 = 4_096;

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

    /// Validate the owner shape without checking declaration membership.
    pub fn validate(&self) -> Result<(), TypeTransformError> {
        let tuple = match self {
            Self::Authored(id) if id.within_path_limit() => return Ok(()),
            Self::Authored(_) => return Err(TypeTransformError::LimitExceeded),
            Self::Tuple(tuple) => tuple,
        };
        if !tuple.module.within_path_limit() || tuple.arity > MAX_TUPLE_BINDER_ARITY {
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

    /// Check a generated tuple's parameter position; authored arity is checked separately.
    pub fn validate_position(&self, position: usize) -> Result<(), TypeTransformError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        scalar::BuiltinType,
        ty::{GenericParam, Ty, substitution::TypeSubstitution},
    };
    use kagari_common::{
        cancellation::CancellationToken, identity::references::DefinitionReferences,
    };

    #[test]
    fn table_binder_references_its_module_and_bounds_parameter_positions() {
        let module = ModuleIdentity::single_file("table.kgr");
        let mut parameter = GenericParam {
            owner: BinderOwner::Tuple(Box::new(TupleBinder {
                module: module.clone(),
                protocol: TupleProtocol::Eq,
                arity: MAX_TUPLE_BINDER_ARITY,
                role: TupleBinderRole::Table,
            })),
            position: MAX_TUPLE_BINDER_ARITY as usize - 1,
        };
        let cancel = CancellationToken::default();
        let mut references = Vec::new();
        parameter
            .visit_definition_ids(
                &mut |id| {
                    references.push(id.clone());
                    Ok(())
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(parameter.owner.authored(), None);
        assert_eq!(parameter.owner.module(), &module);
        assert_eq!(references, [DefinitionId::root(module).unwrap()]);
        parameter.position += 1;
        assert!(!parameter.as_type().within_wire_limits());
    }

    #[test]
    fn substitution_matches_independently_constructed_binders_but_not_other_owners() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(size_of::<GenericParam>(), 24);
        let path = |name| {
            DefinitionId::root(ModuleIdentity::single_file("types.kgr"))
                .unwrap()
                .child(DefinitionKind::Function, name, 0)
                .unwrap()
        };
        let owner = path("run");
        let binder = GenericParam {
            owner: path("run").into(),
            position: 0,
        };
        let arguments = [Ty::Builtin(BuiltinType::I64)];
        let substitution = TypeSubstitution::for_owner(&owner, &arguments);
        let other = GenericParam {
            owner: path("other").into(),
            position: 0,
        }
        .as_type();
        assert_eq!(
            substitution
                .apply(
                    &Ty::Tuple(vec![binder.as_type(), other.clone()]),
                    &Default::default()
                )
                .unwrap(),
            Ty::Tuple(vec![arguments[0].clone(), other]),
        );
    }
}
