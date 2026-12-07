//! Bind prepared semantic owners to physical slots in the existing root service.
use crate::{
    error::RuntimeError,
    host::{HostRegistry, HostRegistryId, RegisteredHostType},
    metadata::TypeId,
    native::registry::NativeRegistry,
};
use kagari_base::identity::definition::DefinitionId;
use std::collections::HashMap;

/// Checked registration facts without Host roots or registry identity.
#[derive(Debug, Clone, Default)]
pub(crate) struct PreparedHostTypes {
    types: HashMap<TypeId, RegisteredHostType>,
    declarations: HashMap<DefinitionId, TypeId>,
}

impl PreparedHostTypes {
    pub(crate) fn publish(self, host: &mut HostRegistry) {
        host.registered_types = self.types;
        host.type_declarations = self.declarations;
    }
}

impl HostRegistry {
    /// Construct runtime-local identity and roots around checked installation facts.
    pub(crate) fn new(prepared: Option<&PreparedHostTypes>) -> Self {
        let prepared = prepared.cloned().unwrap_or_default();
        Self {
            owner: HostRegistryId::default(),
            type_declarations: prepared.declarations,
            registered_types: prepared.types,
            roots: Default::default(),
        }
    }

    pub(crate) fn prepare_native_registration(
        &self,
        registry: &NativeRegistry,
    ) -> Result<PreparedHostTypes, RuntimeError> {
        let mut types = self.registered_types.clone();
        let mut declarations = self.type_declarations.clone();
        for (declaration, id, policy, abi_fingerprint) in registry.metadata.external_bindings() {
            let record = RegisteredHostType {
                policy,
                abi_fingerprint,
            };
            if declarations
                .insert(declaration, id)
                .is_some_and(|previous| previous != id)
                || types
                    .insert(id, record)
                    .is_some_and(|previous| previous != record)
            {
                return Err(RuntimeError::metadata_conflict(
                    "external type slot differs from its registered owner",
                ));
            }
        }
        Ok(PreparedHostTypes {
            types,
            declarations,
        })
    }
}
