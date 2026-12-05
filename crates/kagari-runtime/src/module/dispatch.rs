//! Installation-stable callable routes and exact, checked executable selection.
//!
//! Linking captures a route once. Ordinary calls resolve that route against the
//! installation's current table; generated bodies retain their exact publication.
//! Neither routes nor publication tokens retain an executable lease. A selected
//! target must be retained/published by the existing frame or computation owner
//! before crossing a collection boundary.
pub(in crate::module) mod bindings;
pub(super) mod facts;
pub mod identity;
mod tables;
#[cfg(test)]
mod tests;

use crate::{
    Runtime, StagedReload,
    error::RuntimeError,
    host::HostRegistryId,
    module::{
        ExecutableModule, InstallationId, InstalledProgram,
        dispatch::{
            bindings::{PreparedSelection, RouteIdentity},
            facts::RouteSelection,
            identity::{
                DeclarationIndex, PublicationDefinitions, PublicationMapping, StableDeclarationId,
            },
            tables::DispatchTables,
        },
    },
    reload::ModuleEpoch,
    session::ExecutionPhase,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_bytecode::{module::CallableTarget, program::ModuleRef};
use kagari_exec::{
    call_contracts::generic::GenericBody, exec_types::ConcreteFunctionIdentity,
    native_import::NativeImport, updates::BodyClassification,
};
use kagari_types::callable::Signature;
use std::{collections::HashMap, sync::Arc};

/// Exact installation publication identity, available before publication.
/// This copyable diagnostic/association key contains no code, GC root or lease;
/// possessing it never admits execution or revives an abandoned candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PublicationToken {
    pub(super) registry: HostRegistryId,
    pub(super) installation: InstallationId,
    epoch: ModuleEpoch,
}

impl PublicationToken {
    pub(super) fn new(
        registry: HostRegistryId,
        installation: InstallationId,
        epoch: ModuleEpoch,
    ) -> Self {
        Self {
            registry,
            installation,
            epoch,
        }
    }

    pub fn installation_id(self) -> InstallationId {
        self.installation
    }

    pub fn epoch(self) -> ModuleEpoch {
        self.epoch
    }
}

/// Selection policy established by verified body/import evidence, not capture count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallRouteKind {
    Named,
    Shared,
    Native,
    BodyOwned,
}

/// A checked binding to one installation's declaration/application or exact body.
/// Public path lookup happens before construction; later alias changes cannot retarget
/// this binding. The metadata scope is not an executable owner or a runtime root.
#[derive(Debug, Clone)]
pub struct CallRoute {
    inner: Arc<RouteIdentity>,
}

impl CallRoute {
    pub fn kind(&self) -> CallRouteKind {
        match self.inner.selection.as_ref() {
            RouteSelection::Named { shared: false, .. } => CallRouteKind::Named,
            RouteSelection::Named { shared: true, .. } => CallRouteKind::Shared,
            RouteSelection::Native { .. } => CallRouteKind::Native,
            RouteSelection::BodyOwned => CallRouteKind::BodyOwned,
        }
    }

    pub fn definitions(&self) -> &Arc<PublicationDefinitions> {
        &self.inner.scope
    }

    pub fn declaration(&self) -> Result<Option<StableDeclarationId>, RuntimeError> {
        let id = match self.inner.selection.as_ref() {
            RouteSelection::Named { application, .. } => &application.declaration,
            RouteSelection::Native { import, .. } => &import.instance.declaration,
            RouteSelection::BodyOwned => return Ok(None),
        };
        self.inner.scope.stable_declaration(id).map(Some)
    }

    /// Original checked application. Shared entry arguments/witnesses are separate
    /// call-site evidence; these identity arguments must not be used as an environment.
    pub fn application(&self) -> Option<&ConcreteFunctionIdentity> {
        match self.inner.selection.as_ref() {
            RouteSelection::Named { application, .. } => Some(application),
            RouteSelection::Native { import, .. } => Some(&import.instance),
            RouteSelection::BodyOwned => None,
        }
    }
}

/// Exact selection plus transport from the binding's original declaration scope.
/// Signature/binders remain in the selected owner's lexical scope. Environment construction
/// consumes caller/receiver evidence separately and must retain its original origins.
#[derive(Debug, Clone)]
pub struct SelectedTarget {
    owner: ExecutableModule,
    target: CallableTarget,
    mapping: Arc<PublicationMapping>,
}

impl SelectedTarget {
    pub(crate) fn into_entry(self) -> (ExecutableModule, CallableTarget) {
        (self.owner, self.target)
    }

    pub fn owner(&self) -> &ExecutableModule {
        &self.owner
    }

    pub fn target(&self) -> CallableTarget {
        self.target
    }

    pub fn publication_token(&self) -> PublicationToken {
        self.owner.publication_token()
    }

    pub fn mapping(&self) -> &PublicationMapping {
        &self.mapping
    }

    pub fn signature(&self) -> &Signature {
        &self.record().signature
    }

    pub fn generic(&self) -> Option<&GenericBody> {
        self.record().generic.as_ref()
    }

    pub fn classification(&self) -> Option<&BodyClassification> {
        self.record().classification.as_ref()
    }

    pub fn native_import(&self) -> Option<&NativeImport> {
        match self.target {
            CallableTarget::Native(id) => self.owner.bytecode.native_imports.get(id.index()),
            CallableTarget::Script(_) => None,
        }
    }

    /// Transport another retained caller/receiver scope to this same selected entry.
    /// Target binder preferences are kept; no source/trait lookup is performed.
    pub fn mapping_from(
        &self,
        source: Arc<PublicationDefinitions>,
    ) -> Result<PublicationMapping, RuntimeError> {
        self.mapping.for_source(source)
    }

    fn record(&self) -> &facts::TargetRecord {
        self.owner
            .program
            .dispatch
            .target(self.owner.slot(), self.target)
            .expect("selected checked dispatch target")
    }
}

#[derive(Debug)]
pub(super) struct PublicationDispatch {
    index: DeclarationIndex,
    pub(super) scope: Arc<PublicationDefinitions>,
    tables: DispatchTables,
    routes: HashMap<facts::Placement, CallRoute>,
}

impl PublicationDispatch {
    fn target(&self, module: ModuleRef, target: CallableTarget) -> Option<&facts::TargetRecord> {
        self.tables.target(module, target)
    }
}

impl ExecutableModule {
    pub fn publication_token(&self) -> PublicationToken {
        self.program.dispatch.scope.publication_token()
    }

    /// Copy the original-to-stable declaration map without retaining executable code.
    pub fn publication_definitions(&self) -> Arc<PublicationDefinitions> {
        self.program.dispatch.scope.clone()
    }

    /// Capture verified target policy once, including private/internal checked slots.
    /// This is backend linking metadata, not public-name/visibility admission.
    /// Calling still requires Runtime validation and existing argument/access checks.
    pub fn bind_call_route(&self, target: CallableTarget) -> Result<CallRoute, RuntimeError> {
        self.program
            .dispatch
            .routes
            .get(&(self.slot, target))
            .cloned()
            .ok_or_else(|| invalid("missing checked callable route"))
    }

    pub fn stable_declaration(
        &self,
        id: DefinitionId,
    ) -> Result<StableDeclarationId, RuntimeError> {
        self.program.dispatch.scope.stable_declaration(&id)
    }
}

impl StagedReload {
    /// Association identity for SDK precommit work; it does not publish the candidate.
    pub fn publication_token(&self) -> PublicationToken {
        self.module().publication_token()
    }
}

impl Runtime {
    /// Capture current association identity without returning an executable lease.
    pub fn publication_token(
        &self,
        program: &InstalledProgram,
    ) -> Result<PublicationToken, RuntimeError> {
        self.select_program(program)
            .map(|owner| owner.publication_token())
    }

    /// Admit a previously linked route and select its current or retained body.
    /// Candidate sessions select only their own staged table; they cannot escape to
    /// installed code through a retained external binding. No environment is inferred.
    pub fn select_call_route(&self, route: &CallRoute) -> Result<SelectedTarget, RuntimeError> {
        self.resources().ensure_execution_allowed()?;
        let token = route.inner.scope.token;
        let installation = self
            .modules
            .installations
            .get(&token.installation)
            .ok_or_else(|| invalid("retired callable installation"))?;
        self.modules
            .validate_installation(installation, self.host.owner())?;
        if token.registry != self.host.owner() {
            return Err(invalid("foreign callable installation"));
        }
        let candidate = self.resources().active_session().and_then(|session| {
            (session.options.phase == ExecutionPhase::CandidateInitialization)
                .then(|| session.root.clone())
        });
        let root = if let Some(candidate) = candidate {
            if candidate.publication_token() != token {
                return Err(RuntimeError::execution_phase_violation(
                    "external route in candidate execution",
                ));
            }
            candidate
        } else {
            let current = self.modules.capture_current(installation)?;
            if !route.inner.scope.is_published() {
                return Err(RuntimeError::execution_phase_violation(
                    "staged callable requires candidate execution",
                ));
            }
            current
        };
        let prepared = if root.publication_token() == token
            || matches!(route.inner.selection.as_ref(), RouteSelection::BodyOwned)
        {
            route.inner.initial.clone()
        } else {
            self.modules.prepared_route(route)?
        };
        self.select_prepared_call(&prepared)
    }

    pub(crate) fn select_prepared_call(
        &self,
        prepared: &PreparedSelection,
    ) -> Result<SelectedTarget, RuntimeError> {
        let (owner, target) = self.select_prepared_entry(prepared)?;
        Ok(SelectedTarget {
            owner,
            target,
            mapping: prepared.mapping.clone(),
        })
    }

    /// Ordinary direct calls need only the checked entry; generic transport
    /// metadata is retained by the table and is not cloned on this path.
    pub(crate) fn select_prepared_entry(
        &self,
        prepared: &PreparedSelection,
    ) -> Result<(ExecutableModule, CallableTarget), RuntimeError> {
        let owner = self
            .modules
            .loaded(prepared.owner)
            .ok_or_else(|| invalid("selected callable body was released"))?;
        self.validate_executable_module(&owner)?;
        Ok((owner, prepared.target))
    }
}

pub(super) fn invalid(message: impl Into<String>) -> RuntimeError {
    RuntimeError::module_validation(message)
}
