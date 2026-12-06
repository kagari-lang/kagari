//! Entry environments normalize checked IDs without rebinding lexical values or proofs.
use crate::{
    Runtime,
    error::{RuntimeError, reason::StaleHandleReason},
    execution::roots::SessionId,
    execution_metadata::{environments::AdmittedEnvironment, managed::sources::MetadataSource},
    module::{ExecutableModule, dispatch::SelectedTarget},
};

impl Runtime {
    /// Transport an already applied semantic environment to one exact selection.
    /// Type arguments, receiver relationships and construction recipes retain their
    /// original scopes; only binders and witness lookup keys change publication.
    /// The destination dependency suffix protects the result through collection.
    /// Publish its actual edge into the frame/object before retiring preparation.
    pub(crate) fn transport_environment(
        &mut self,
        execution: SessionId,
        source: &ExecutableModule,
        selected: &SelectedTarget,
        environment: &AdmittedEnvironment,
    ) -> Result<AdmittedEnvironment, RuntimeError> {
        self.resources.ensure_execution_allowed()?;
        // Transport reads accepted immutable identity facts, not the old body's
        // executable state. A named relationship may outlive that mutable revision.
        // Actual retained dependencies are admitted through the environment graph;
        // only the selected computation requires executable availability here.
        if !source.belongs_to(self.host.owner()) {
            return Err(StaleHandleReason::ExecutableModuleBelongsToAnotherRuntime.into());
        }
        self.validate_executable_module(selected.owner())?;
        if !environment.facts().types.belongs_to(source) {
            return Err(RuntimeError::module_validation("type environment origin"));
        }
        if source.publication_token() == selected.publication_token() {
            self.validate_environment(environment)?;
            return Ok(environment.clone());
        }
        let snapshot = self.environment_snapshot(environment)?;
        let protected = [MetadataSource::AdmittedEnvironment(environment)];
        let record = snapshot
            .record
            .transported(self, selected, &snapshot.groups)?;
        self.alloc_environment(execution, record, &protected)
    }
}
