//! Validate each emitted access against the exact admitted field binding and schema.

use super::InstancePlanner;
use crate::source::lower::MirLoweringError;
use kagari_exec::declarations::host::HostFieldRef;
use kagari_types::ty::Ty;

impl InstancePlanner<'_> {
    pub(in crate::source::lower) fn verify_host_field(
        &self,
        field: &HostFieldRef,
        ty: &Ty,
        write: bool,
    ) -> Result<(), MirLoweringError> {
        self.check()?;
        let owner = field.owner();
        let module = self
            .declaration_module(owner)
            .ok_or_else(|| MirLoweringError::MissingHostDeclaration(owner.clone()))?;
        if !module.registered_host_fields().contains(field) {
            return Err(MirLoweringError::MissingBinding(
                "no registered binding for checked Host field",
            ));
        }
        let schema = module
            .registered_host_schemas()
            .iter()
            .find(|schema| &schema.declaration == owner)
            .ok_or_else(|| MirLoweringError::MissingHostDeclaration(owner.clone()))?;
        let definition = field.resolve(schema).map_err(|_| {
            MirLoweringError::MissingBinding("invalid registered Host field identity")
        })?;
        if &definition.ty != ty {
            return Err(MirLoweringError::MissingBinding(
                "registered Host field type differs from checked selection",
            ));
        }
        if write && !definition.mutable {
            return Err(MirLoweringError::MissingBinding(
                "registered Host field is not writable",
            ));
        }
        if !write && !definition.host_policy.is_some_and(|policy| policy.readable) {
            return Err(MirLoweringError::MissingBinding(
                "registered Host field is not readable",
            ));
        }
        Ok(())
    }
}
