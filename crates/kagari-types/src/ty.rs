//! Semantic type expressions and scoped generic constraints; no execution representation.
pub mod access;
pub mod binder;
mod bounds;
pub mod identity;
pub mod inheritance;
pub mod matching;
mod order;
mod references;

mod shape;
pub mod substitution;
#[doc(hidden)]
pub mod wire;

use crate::{
    range::RangeKind,
    scalar::BuiltinType,
    ty::{binder::BinderOwner, substitution::TypeSubstitution},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use std::collections::BTreeMap;

/// Semantic types preserve nominal identity and container arguments.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NominalTy {
    pub declaration: DefinitionId,
    pub arguments: Vec<Ty>,
    pub associated_types: BTreeMap<DefinitionId, Ty>,
}

impl NominalTy {
    /// A required view can leave outputs unspecified; specified outputs remain
    /// invariant and must equal the concrete implementation's checked outputs.
    pub fn satisfies(&self, required: &Self) -> bool {
        self.declaration == required.declaration
            && self.arguments == required.arguments
            && required
                .associated_types
                .iter()
                .all(|(member, ty)| self.associated_types.get(member) == Some(ty))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ty {
    Projection {
        arguments: Vec<Ty>,
        receiver: Box<Ty>,
        interface: Box<NominalTy>,
        member: DefinitionId,
    },
    Host(DefinitionId),
    /// Receiver template in a trait signature, never an executable value layout.
    SelfType(DefinitionId),
    /// Valid only in a generic template, never in a concrete executable layout.
    Parameter {
        owner: BinderOwner,
        position: usize,
    },
    Builtin(BuiltinType),
    Tuple(Vec<Ty>),
    Function {
        params: Vec<Ty>,
        result: Box<Ty>,
    },

    Range(Box<Ty>, RangeKind),
    Array(Box<Ty>),

    Struct(NominalTy),
    /// A nominal script-heap object backed by a registered traced Rust payload.
    NativeObject(NominalTy),
    Enum(NominalTy),
    Trait(NominalTy),
}

impl Ty {
    pub(crate) fn nominal_identity(&self) -> Option<(&DefinitionId, DefinitionKind)> {
        Some(match self {
            Self::Struct(nominal) => (&nominal.declaration, DefinitionKind::Struct),
            Self::Enum(nominal) => (&nominal.declaration, DefinitionKind::Enum),
            Self::Trait(nominal) => (&nominal.declaration, DefinitionKind::Trait),
            Self::Host(id) => (id, DefinitionKind::HostType),
            Self::NativeObject(nominal) => (&nominal.declaration, DefinitionKind::NativeType),
            _ => return None,
        })
    }

    pub fn contains_projection(&self) -> bool {
        self.any_component(|ty| matches!(ty, Self::Projection { .. }))
    }

    pub(crate) fn contains_parameter(&self) -> bool {
        self.any_component(|ty| matches!(ty, Self::Parameter { .. }))
    }

    pub fn is_concrete(&self) -> bool {
        !self.any_component(|ty| {
            matches!(
                ty,
                Self::Projection { .. } | Self::Parameter { .. } | Self::SelfType(_)
            )
        })
    }

    fn any_component(&self, test: impl Fn(&Ty) -> bool) -> bool {
        let mut pending = vec![self];
        while let Some(ty) = pending.pop() {
            if test(ty) {
                return true;
            }
            match ty {
                Self::Projection {
                    receiver,
                    interface,
                    arguments,
                    ..
                } => {
                    pending.push(receiver);
                    pending.extend(&interface.arguments);
                    pending.extend(interface.associated_types.values());
                    pending.extend(arguments);
                }
                Self::Struct(ty) | Self::NativeObject(ty) | Self::Enum(ty) | Self::Trait(ty) => {
                    pending.extend(&ty.arguments);
                    pending.extend(ty.associated_types.values());
                }
                Self::Tuple(items) => pending.extend(items),
                Self::Array(item) | Self::Range(item, _) => pending.push(item),

                Self::Function { params, result } => {
                    pending.extend(params);
                    pending.push(result);
                }
                Self::Host(_) | Self::Builtin(_) | Self::SelfType(_) | Self::Parameter { .. } => {}
            }
        }
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenericParam {
    pub owner: BinderOwner,
    pub position: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GenericBound {
    pub ty: Ty,
    pub constraints: Vec<NominalTy>,
}

impl Ty {
    pub fn instantiate(&self, owner: &DefinitionId, arguments: &[Ty]) -> Option<Self> {
        let result = TypeSubstitution::for_owner(owner, arguments)
            .apply(self, &CancellationToken::default())
            .ok()?;
        result.is_concrete().then_some(result)
    }
}
