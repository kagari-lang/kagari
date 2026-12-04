//! Terminal executable roles for module-owned protocol helpers.
use crate::{
    decode_limits::MAX_NESTED_RECORDS,
    types::{ConcreteFunctionIdentity, GeneratedEntry},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    declaration::requirement::NativeCallableRequirement,
    language::Protocol,
    ty::{NominalTy, Ty, binder::TupleProtocol, substitution::TypeTransformError},
};
use std::{cmp::Ordering, num::NonZeroU32, sync::Arc};

/// A declaration-backed table or the exact placement of generated evidence.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InterfaceTableKey {
    Authored(DefinitionId),
    Intrinsic(Arc<IntrinsicTableKey>),
    SharedTuple {
        module: ModuleIdentity,
        protocol: TupleProtocol,
        arity: NonZeroU32,
    },
}

/// Shared by the table, its wrapper and independent checked construction routes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IntrinsicTableKey {
    pub module: ModuleIdentity,
    pub receiver: Ty,
    pub interface: NominalTy,
}

impl From<DefinitionId> for InterfaceTableKey {
    fn from(id: DefinitionId) -> Self {
        Self::Authored(id)
    }
}

impl InterfaceTableKey {
    pub fn intrinsic(module: ModuleIdentity, receiver: Ty, interface: NominalTy) -> Self {
        Self::Intrinsic(Arc::new(IntrinsicTableKey {
            module,
            receiver,
            interface,
        }))
    }

    /// Check the key's shape without admitting any declarations or proofs.
    pub fn valid(&self) -> bool {
        self.module().within_path_limit()
            && match self {
                Self::Authored(id) => id.kind() == Some(DefinitionKind::Impl),
                Self::Intrinsic(key) => {
                    let IntrinsicTableKey {
                        receiver,
                        interface,
                        ..
                    } = key.as_ref();
                    receiver.is_concrete()
                        && receiver.within_wire_limits()
                        && Protocol::from_definition(&interface.declaration).is_some()
                        && interface.arguments.len() <= MAX_NESTED_RECORDS
                        && interface.associated_types.len() <= MAX_NESTED_RECORDS
                        && interface
                            .arguments
                            .iter()
                            .chain(interface.associated_types.values())
                            .all(|ty| ty.is_concrete() && ty.within_wire_limits())
                }
                Self::SharedTuple { arity, .. } => arity.get() as usize <= MAX_NESTED_RECORDS,
            }
    }

    pub fn authored(&self) -> Option<&DefinitionId> {
        match self {
            Self::Authored(id) => Some(id),
            _ => None,
        }
    }

    pub fn module(&self) -> &ModuleIdentity {
        match self {
            Self::Authored(id) => id.module(),
            Self::Intrinsic(key) => &key.module,
            Self::SharedTuple { module, .. } => module,
        }
    }

    /// Canonical order for deterministic selection among equivalent bridge views.
    pub fn canonical_cmp(
        &self,
        other: &Self,
        cancel: &CancellationToken,
    ) -> Result<Ordering, TypeTransformError> {
        let role = |key: &Self| match key {
            Self::Authored(_) => 0,
            Self::Intrinsic(_) => 1,
            Self::SharedTuple { .. } => 2,
        };
        let leading = self
            .module()
            .cmp(other.module())
            .then_with(|| role(self).cmp(&role(other)));
        if !leading.is_eq() {
            return Ok(leading);
        }
        Ok(match (self, other) {
            (Self::Authored(left), Self::Authored(right)) => left.cmp(right),
            (
                Self::SharedTuple {
                    protocol, arity, ..
                },
                Self::SharedTuple {
                    protocol: right,
                    arity: right_arity,
                    ..
                },
            ) => protocol.cmp(right).then(arity.cmp(right_arity)),
            (Self::Intrinsic(left), Self::Intrinsic(right)) => {
                let receiver = left.receiver.canonical_cmp(&right.receiver, cancel)?;
                if receiver.is_eq() {
                    Ty::Trait(left.interface.clone())
                        .canonical_cmp(&Ty::Trait(right.interface.clone()), cancel)?
                } else {
                    receiver
                }
            }
            _ => unreachable!("same key role"),
        })
    }

    pub fn is_bridge(&self) -> bool {
        !matches!(self, Self::Authored(_))
    }

    /// Construct a terminal wrapper identity without granting declaration or table membership.
    pub fn wrapper(&self, member: &DefinitionId) -> Option<ConcreteFunctionIdentity> {
        let key = BridgeWrapper {
            table: self.clone(),
            member: member.clone(),
        };
        key.valid().then(|| ConcreteFunctionIdentity {
            declaration: DefinitionId::root(self.module().clone()).expect("validated module path"),
            generated: Some(GeneratedEntry::BridgeWrapper(key).into()),
            arguments: Vec::new(),
        })
    }
}

/// A forwarding wrapper belongs to one exact table and one authored trait member.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BridgeWrapper {
    pub table: InterfaceTableKey,
    pub member: DefinitionId,
}

impl BridgeWrapper {
    pub(super) fn valid(&self) -> bool {
        let Some(parent) = self.member.parent() else {
            return false;
        };
        self.table.valid()
            && self.member.kind() == Some(DefinitionKind::Method)
            && self.member.occurrence() == Some(0)
            && match &self.table {
                InterfaceTableKey::Authored(_) => false,
                InterfaceTableKey::Intrinsic(key) => &key.interface.declaration == parent,
                InterfaceTableKey::SharedTuple {
                    protocol, arity, ..
                } => {
                    arity.get() as usize <= MAX_NESTED_RECORDS
                        && match protocol {
                            TupleProtocol::PartialEq => {
                                Protocol::from_definition(parent) == Some(Protocol::PartialEq)
                            }
                            TupleProtocol::Hash => {
                                Protocol::from_definition(parent) == Some(Protocol::Hash)
                            }
                            TupleProtocol::Eq => false,
                        }
                }
            }
    }
}

/// The receiving module is the function identity's placement. A helper has
/// no authored declaration or enclosing executable instance.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProtocolHelper {
    SharedTuple {
        protocol: TupleProtocol,
        arity: NonZeroU32,
    },
    Closed {
        protocol: Protocol,
        receiver: Ty,
        interface: Option<NominalTy>,
    },
}

impl ProtocolHelper {
    /// Whether the applied arguments or associated bindings select the helper.
    pub fn requires_application(protocol: Protocol) -> bool {
        protocol.iteration()
            || matches!(
                protocol,
                Protocol::Fn
                    | Protocol::From
                    | Protocol::Neg
                    | Protocol::Add
                    | Protocol::Sub
                    | Protocol::Mul
                    | Protocol::Div
                    | Protocol::Rem
            )
    }

    pub(super) fn valid(&self) -> bool {
        match self {
            Self::SharedTuple { protocol, arity } => {
                matches!(protocol, TupleProtocol::PartialEq | TupleProtocol::Hash)
                    && arity.get() as usize <= MAX_NESTED_RECORDS
            }
            Self::Closed {
                protocol,
                receiver,
                interface,
            } => {
                (Self::requires_application(*protocol)
                    || matches!(
                        protocol,
                        Protocol::PartialEq
                            | Protocol::PartialOrd
                            | Protocol::Ord
                            | Protocol::Hash
                            | Protocol::Debug
                            | Protocol::Display
                    ))
                    && receiver.within_wire_limits()
                    && receiver.is_concrete()
                    && Self::requires_application(*protocol) == interface.is_some()
                    && interface.as_ref().is_none_or(|interface| {
                        Protocol::from_definition(&interface.declaration) == Some(*protocol)
                            && interface
                                .arguments
                                .iter()
                                .chain(interface.associated_types.values())
                                .all(|ty| ty.within_wire_limits() && ty.is_concrete())
                    })
            }
        }
    }

    /// Match the key to the independently checked callable requirement. This
    /// does not establish that the selected supplier contains the helper body.
    pub fn matches_closed(&self, protocol: Protocol, required: &NativeCallableRequirement) -> bool {
        matches!(self, Self::Closed { protocol: actual, receiver, interface }
        if *actual == protocol
            && *receiver == required.receiver
            && if Self::requires_application(protocol) {
                interface.as_ref() == Some(&required.interface)
            } else {
                interface.is_none()
            })
    }
}
