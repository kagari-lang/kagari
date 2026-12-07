use crate::{
    error::RuntimeError,
    host::{
        HostBorrowTable, HostObjectId, HostRegistry, HostRegistryId, HostRootHandle,
        HostSchemaEpoch,
    },
    metadata::TypeId,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::declarations::host::HostTypeOwnership;

impl Default for HostRegistry {
    fn default() -> Self {
        Self::new(None)
    }
}

impl HostRegistry {
    pub(crate) fn owner(&self) -> HostRegistryId {
        self.owner
    }

    pub(crate) fn matches_type(&self, type_id: TypeId, declaration: &DefinitionId) -> bool {
        self.type_declarations.get(declaration) == Some(&type_id)
    }

    /// Authenticate the live root identity without granting write access.
    pub(crate) fn matches_root(&self, root: HostRootHandle) -> bool {
        self.root(root.object_id)
            .is_some_and(|registered| registered.same_identity(root))
    }

    pub fn register_root(
        &mut self,
        object_id: HostObjectId,
        type_id: TypeId,
        schema_epoch: HostSchemaEpoch,
    ) -> Result<HostRootHandle, RuntimeError> {
        if self.roots.contains_key(&object_id) {
            return Err(RuntimeError::metadata_conflict(format!(
                "host root {}",
                object_id.0
            )));
        }
        let Some(info) = self.registered_types.get(&type_id) else {
            return Err(RuntimeError::host_call_failure(
                "host root type is not registered",
            ));
        };
        if info.policy.ownership != HostTypeOwnership::HostRoot {
            return Err(RuntimeError::host_call_failure(
                "host root type must use HostRoot ownership",
            ));
        }
        let root = HostRootHandle::new(
            self.owner,
            object_id,
            type_id,
            schema_epoch,
            info.abi_fingerprint,
        );
        self.roots.insert(object_id, Some(root));
        Ok(root)
    }

    pub(crate) fn retire_root(
        &mut self,
        root: HostRootHandle,
        borrows: &HostBorrowTable,
    ) -> Result<(), RuntimeError> {
        let slot = self
            .roots
            .get_mut(&root.object_id)
            .filter(|slot| slot.is_some_and(|registered| registered.same_identity(root)))
            .ok_or_else(|| RuntimeError::host_call_failure("host root is not registered"))?;
        if root.is_readonly() {
            return Err(RuntimeError::host_call_failure(
                "host root handle is readonly",
            ));
        }
        if borrows.is_borrowed(root.object_id) {
            return Err(RuntimeError::host_borrow_conflict(
                "host root has an active borrow",
            ));
        }
        *slot = None;
        Ok(())
    }

    pub fn root(&self, object_id: HostObjectId) -> Option<HostRootHandle> {
        self.roots.get(&object_id).copied().flatten()
    }

    pub fn roots(&self) -> impl Iterator<Item = HostRootHandle> + '_ {
        self.roots.values().copied().flatten()
    }
}
