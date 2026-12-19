//! Classify a selected field by its immediate receiver, not the place root.

use super::Builder;
use crate::source::elaborate::{ElaborationError, model::HostField};
use kagari_base::{identity::definition::DefinitionId, span::Span};
use kagari_exec::declarations::host::HostFieldRef;
use kagari_types::ty::{Ty, TyKind};

impl Builder<'_, '_> {
    pub(super) fn host_field<R>(
        &self,
        receiver: R,
        receiver_ty: &Ty,
        field: &DefinitionId,
        span: Span,
    ) -> Result<Option<HostField<R>>, ElaborationError> {
        let TyKind::Host(owner) = receiver_ty.kind() else {
            return Ok(None);
        };
        let field = HostFieldRef::new(field.clone())
            .ok()
            .filter(|field| field.owner() == &owner.declaration)
            .ok_or_else(|| self.error(Some(span), "invalid checked Host field selection"))?;
        Ok(Some(HostField { receiver, field }))
    }
}
