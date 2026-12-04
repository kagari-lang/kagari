//! Applied enum members retain their generation-pinned layout and declaration.
use crate::{error::RuntimeError, module::EnumVariantRef};
use kagari_common::identity::definition::DefinitionId;

#[derive(Debug)]
pub(crate) struct PreparedEnumMember {
    layout: EnumVariantRef,
}

impl PreparedEnumMember {
    pub(super) fn new(layout: EnumVariantRef) -> Result<Self, RuntimeError> {
        if layout.variant().declaration.parent() != Some(&layout.layout().declaration) {
            return Err(RuntimeError::module_validation(
                "enum variant declaration owner",
            ));
        }
        Ok(Self { layout })
    }

    pub(crate) fn layout(&self) -> &EnumVariantRef {
        &self.layout
    }

    pub(crate) fn name(&self) -> Option<&str> {
        self.layout.variant().declaration.name()
    }

    pub(crate) fn matches_identity(&self, identity: &DefinitionId) -> bool {
        &self.layout.variant().declaration == identity
    }
}
