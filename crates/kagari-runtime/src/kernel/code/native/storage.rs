use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::compact::program::CompactProgram;
use kagari_exec::{
    declarations::{TypeDef, TypeDefKind},
    exec_types::PublicItem,
};

use crate::kernel::{
    code::{LinkError, ProgramImage, poll},
    native::binding::storage::ManagedStorage,
};

impl ProgramImage {
    pub(in crate::kernel) fn native_storage(&self) -> &ManagedStorage {
        &self.natives.storage
    }
}

pub(super) fn link(
    program: &CompactProgram,
    installed: Option<&ManagedStorage>,
    cancel: &CancellationToken,
) -> Result<ManagedStorage, LinkError> {
    let mut linked = ManagedStorage::default();
    let Some(installed) = installed.filter(|storage| !storage.is_empty()) else {
        return Ok(linked);
    };
    let mut link_type = |id: DefinitionId, definition: &TypeDef| {
        linked
            .link_type(installed, id.clone(), definition)
            .map_err(|_| LinkError::NativeStorage(id))
    };
    for module in &program.modules {
        poll(cancel)?;
        for item in &module.contract.public_items {
            poll(cancel)?;
            if let PublicItem::Type(definition) = item
                && matches!(definition.kind, TypeDefKind::NativeStorage(_))
            {
                let id = DefinitionId::root(module.identity.clone())
                    .and_then(|owner| {
                        owner.child(definition.kind.definition_kind(), &definition.name, 0)
                    })
                    .expect("verified public Native storage identity");
                link_type(id, definition)?;
            }
        }
        for ty in &module.contract.private_types {
            poll(cancel)?;
            if matches!(ty.definition.kind, TypeDefKind::NativeStorage(_)) {
                link_type(ty.declaration.clone(), &ty.definition)?;
            }
        }
    }
    Ok(linked)
}
