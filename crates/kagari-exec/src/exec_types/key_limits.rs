//! Resource shape of the flat portable executable keys, independent of admission.
use crate::decode_limits as type_limits;
use crate::{
    decode_limits::MAX_NESTED_RECORDS,
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication,
        MAX_EXECUTABLE_NESTING,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
};
use kagari_base::identity::references::DefinitionReferenceError;
use kagari_types::ty::{NominalTy, Ty};

/// One flat key record or independently encoded `WireType` payload. A shared
/// owner or table is visited again for every occurrence in the portable record.
pub enum KeyResource<'a> {
    Record,
    Type(&'a Ty),
}

impl ConcreteFunctionIdentity {
    /// Visit the complete owner chain, checking collection sizes before visiting
    /// their payloads. Callers supply type validation and aggregate accounting.
    pub fn visit_key_resources<E: From<DefinitionReferenceError>>(
        &self,
        mut visit: impl FnMut(KeyResource<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        visit_identity_nodes(self, |node| visit_node_resources(node, &mut visit))
    }

    /// Check the complete key before recursive comparisons or hashing. This does
    /// not establish semantic placement, membership, or concrete type validity.
    pub fn within_wire_limits(&self) -> bool {
        self.visit_key_resources(|resource| match resource {
            KeyResource::Type(ty) if !ty.within_wire_limits() => {
                Err(DefinitionReferenceError::LimitExceeded)
            }
            _ => Ok(()),
        })
        .is_ok()
    }
}

impl InterfaceTableKey {
    /// Visit the table key and its independently encoded type payloads.
    pub fn visit_key_resources<E: From<DefinitionReferenceError>>(
        &self,
        mut visit: impl FnMut(KeyResource<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        visit(KeyResource::Record)?;
        match self {
            Self::Authored(_) | Self::SharedTuple { .. } => Ok(()),
            Self::Intrinsic(key) => {
                visit(KeyResource::Type(&key.receiver))?;
                visit_nominal(&key.interface, &mut visit)
            }
        }
    }
}

impl InterfaceTableApplication {
    /// Visit the key and the separately encoded application arguments.
    pub fn visit_key_resources<E: From<DefinitionReferenceError>>(
        &self,
        mut visit: impl FnMut(KeyResource<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        self.key.visit_key_resources(&mut visit)?;
        visit_types(&self.arguments, MAX_NESTED_RECORDS, &mut visit)
    }
}

pub(super) fn visit_identity_nodes<'a, E: From<DefinitionReferenceError>>(
    mut node: &'a ConcreteFunctionIdentity,
    mut visit: impl FnMut(&'a ConcreteFunctionIdentity) -> Result<(), E>,
) -> Result<(), E> {
    for _ in 0..MAX_EXECUTABLE_NESTING {
        visit(node)?;
        let Some(parent) = node.enclosing() else {
            return Ok(());
        };
        node = parent;
    }
    Err(DefinitionReferenceError::LimitExceeded.into())
}

pub(super) fn visit_node_resources<E: From<DefinitionReferenceError>>(
    node: &ConcreteFunctionIdentity,
    visit: &mut impl FnMut(KeyResource<'_>) -> Result<(), E>,
) -> Result<(), E> {
    visit(KeyResource::Record)?;
    visit_types(&node.arguments, MAX_NESTED_RECORDS, visit)?;
    match node.generated.as_deref() {
        Some(GeneratedEntry::BridgeWrapper(wrapper)) => wrapper.table.visit_key_resources(visit),
        Some(GeneratedEntry::CallableAdapter(adapter)) => {
            visit(KeyResource::Type(&adapter.receiver))?;
            visit_nominal(&adapter.interface, visit)
        }
        Some(GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
            receiver,
            interface,
            ..
        })) => {
            visit(KeyResource::Type(receiver))?;
            if let Some(interface) = interface {
                visit_nominal(interface, visit)?;
            }
            Ok(())
        }
        None
        | Some(
            GeneratedEntry::Closure { .. }
            | GeneratedEntry::AsyncResume { .. }
            | GeneratedEntry::RelocatedLocal { .. }
            | GeneratedEntry::ProtocolHelper(ProtocolHelper::SharedTuple { .. }),
        ) => Ok(()),
    }
}

fn visit_nominal<E: From<DefinitionReferenceError>>(
    value: &NominalTy,
    visit: &mut impl FnMut(KeyResource<'_>) -> Result<(), E>,
) -> Result<(), E> {
    // NominalTyRecord has two independently bounded collections of WireType.
    visit(KeyResource::Record)?;
    let limit = type_limits::MAX_NESTED_RECORDS;
    if value.associated_types.len() > limit {
        return Err(DefinitionReferenceError::LimitExceeded.into());
    }
    visit_types(&value.arguments, limit, visit)?;
    for ty in value.associated_types.values() {
        visit(KeyResource::Type(ty))?;
    }
    Ok(())
}

fn visit_types<E: From<DefinitionReferenceError>>(
    types: &[Ty],
    limit: usize,
    visit: &mut impl FnMut(KeyResource<'_>) -> Result<(), E>,
) -> Result<(), E> {
    if types.len() > limit {
        return Err(DefinitionReferenceError::LimitExceeded.into());
    }
    for ty in types {
        visit(KeyResource::Type(ty))?;
    }
    Ok(())
}
