//! Native applications can have several exact, module-owned witness environments.
use crate::{
    exec_types::ConcreteFunctionIdentity,
    updates::{
        DemandEnvelope,
        demands::Walker,
        limits::{Budget, UpdateError},
    },
};
use kagari_base::identity::definition::DefinitionId;

impl Walker<'_> {
    /// Return every checked importing environment, never an arbitrary representative.
    /// Generated adapter placement is not part of the native application's identity,
    /// but remains part of each exact witness and its executable coverage demand.
    pub(super) fn find_natives(
        &mut self,
        instance: &ConcreteFunctionIdentity,
        binding: Option<&DefinitionId>,
        budget: &mut Budget<'_>,
    ) -> Result<Vec<usize>, UpdateError> {
        budget.key(instance)?;
        let mut found: Vec<usize> = Vec::new();
        for &index in self.native_indices.get(instance).into_iter().flatten() {
            budget.visit()?;
            let native = &self.coverage.natives[index];
            if binding.is_some_and(|id| &native.import.binding != id) {
                return Err(UpdateError::InvalidEvidence);
            }
            if !self.native_validated.contains(&index) {
                let declaration = self
                    .catalog
                    .native_declaration(instance.declaration.clone())
                    .ok_or_else(|| UpdateError::MissingNative(instance.clone()))?;
                if !native
                    .import
                    .matches_declaration(declaration, self.catalog, budget.cancel)?
                {
                    return Err(UpdateError::InvalidEvidence);
                }
                self.native_validated.insert(index);
            }
            if let Some(previous) = found.first() {
                let previous = self.coverage.natives[*previous].import;
                // Calling convention and entry contract must agree. Only selected
                // callable/result witnesses and trusted callback closures may differ.
                if previous.binding != native.import.binding
                    || previous.signature != native.import.signature
                    || previous.requirements != native.import.requirements
                    || previous.receiver_access != native.import.receiver_access
                {
                    return Err(UpdateError::InvalidEvidence);
                }
            }
            budget.records(1)?;
            found.push(index);
        }
        Ok(found)
    }

    pub(super) fn native(
        &mut self,
        index: usize,
        envelope: &DemandEnvelope,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        let native = &self.coverage.natives[index];
        let import = native.import;
        budget.application(&import.instance)?;
        // Distinct imports of the same application can carry different selected callbacks.
        if !self.native_seen.insert(index) {
            return Ok(());
        }
        if let Some(callbacks) = native.callbacks {
            for callback in callbacks {
                self.call(callback, envelope, budget)?;
            }
        }
        // None remains unknown. This traversal proves coverage, not sealed closure.
        for operation in &import.callables {
            self.operation(operation, envelope, budget)?;
        }
        if let Some(adapter) = &import.result_adapter {
            self.construction(&adapter.implementation, budget)?;
        }
        Ok(())
    }
}
