//! Public members are closed exports. A Native row still needs an admitted
//! witness in the requested importer, independently of its exported name.
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::evidence::Target;
use kagari_types::ty::{Ty, TyKind};

use crate::code::{NamedEntry, NativeMemberEntry, StagedProgram};

impl StagedProgram {
    pub(crate) fn bind_inherent(
        &self,
        receiver: &Ty,
        name: &str,
        arguments: &[Ty],
    ) -> Option<(NamedEntry, bool)> {
        let member = self
            .reload
            .catalog
            .exports()
            .member(receiver, name, arguments)?;
        let Target::Script(key) = &member.target else {
            return None;
        };
        Some((self.bind_named(key)?, member.has_receiver))
    }

    pub(crate) fn bind_native_inherent(
        &self,
        receiver: &Ty,
        importer: &ModuleIdentity,
        arguments: &[Ty],
        selects: impl Fn(&DefinitionId, &str) -> bool,
    ) -> Option<(NativeMemberEntry, bool)> {
        if !matches!(receiver.kind(), TyKind::NativeObject(_)) {
            return None;
        }
        let mut candidates =
            self.reload
                .catalog
                .exports()
                .members()
                .filter_map(|((ty, name, args), item)| {
                    let Target::Native(key) = &item.target else {
                        return None;
                    };
                    (ty == receiver
                        && args == arguments
                        && selects(&key.instance.declaration, name))
                    .then_some((&key.instance, item.has_receiver))
                });
        let (identity, has_receiver) = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        let slot = self
            .reload
            .native_slots
            .retained_member(importer, identity)?;
        Some((
            NativeMemberEntry {
                lineage: self.image.code.lineage_id(),
                slot,
            },
            has_receiver,
        ))
    }
}
