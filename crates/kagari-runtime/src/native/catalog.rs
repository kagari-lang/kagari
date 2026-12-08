//! Immutable native contracts used for cross-package authoring and installation.
mod authored;
#[cfg(test)]
mod authored_tests;
mod dependencies;
mod ownership;
mod projection;
mod proofs;
mod rust_types;
pub mod source;
mod validation;
mod verified_provider;
use crate::{
    error::RuntimeError,
    native::catalog::{rust_types::RustTypes, source::CheckedSource},
};
#[cfg(any(test, feature = "legacy-test-support"))]
use crate::{
    error::reason::CancellationReason,
    native::bundled::installation::builtin as builtin_installation,
};
#[cfg(any(test, feature = "legacy-test-support"))]
use kagari_base::cancellation::CancellationToken;
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_bytecode::program::verified::VerifiedProductIdentity;
#[cfg(any(test, feature = "legacy-test-support"))]
use kagari_core_image::owns as is_builtin_owner;
use kagari_exec::{
    declarations::{NativeDeclaration, TraitDef, TypeDef, host::HostFieldRef, module::ImplDecl},
    exec_types::InterfaceTable,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Exact contracts for native authoring. Neither a declaration nor its origin installs a handler.
#[derive(Debug, Clone, Default)]
pub struct DeclarationCatalog {
    /// Actual module providers, including empty and re-export-only modules. Partial
    /// dependency records and references do not establish module ownership.
    /// This authoring inventory is separate from executable contract requirements.
    module_owners: Arc<BTreeSet<ModuleIdentity>>,
    /// Origin of verified module contracts, including requirements in a partial view.
    /// Unlike `module_owners`, a required origin does not publish a complete owner.
    authored: Arc<BTreeMap<ModuleIdentity, VerifiedProductIdentity>>,
    /// Public source value types in mixed built-in modules. Evidence is per type:
    /// sibling private types, Native storage and bindings keep their own authority.
    authored_types: Arc<BTreeMap<DefinitionId, VerifiedProductIdentity>>,
    /// Unsealed provider headers. Never used as executable dependency evidence.
    pub(in crate::native) checked: Option<Arc<CheckedSource>>,
    pub(crate) rust_types: RustTypes,
    /// Authoring-only Markdown; excluded from executable contract comparisons.
    pub(crate) documentation: Arc<BTreeMap<DefinitionId, String>>,
    pub(crate) types: Arc<BTreeMap<DefinitionId, TypeDef>>,
    pub(crate) traits: Arc<BTreeMap<DefinitionId, TraitDef>>,
    pub(crate) declarations: Arc<BTreeMap<DefinitionId, NativeDeclaration>>,
    pub(crate) implementations: Arc<BTreeMap<DefinitionId, ImplDecl>>,
    /// Script implementation ABI only: no executable bodies, native entries or dispatch bridges.
    pub(crate) source_impls: Arc<BTreeMap<DefinitionId, InterfaceTable>>,
    /// Exact declared field binding slots, separate from their owning schemas.
    pub(crate) host_fields: Arc<BTreeSet<HostFieldRef>>,
}

impl DeclarationCatalog {
    /// Add bundled core and alloc contracts for authoring and adapter configuration.
    /// Does not modify any runtime or supply source documents.
    /// Do not pass this enriched catalog to
    /// [`NativeInstallation::prepare_checked_source`](crate::native::installation::NativeInstallation::prepare_checked_source):
    /// installation adds its own built-in contracts and rejects batches that claim their owners.
    #[cfg(any(test, feature = "legacy-test-support"))]
    #[doc(hidden)]
    pub fn with_builtin_core(mut self, cancel: &CancellationToken) -> Result<Self, RuntimeError> {
        cancel
            .check()
            .map_err(|_| CancellationReason::DeclarationCorrespondenceCancelled)?;
        self.merge(builtin_installation()?.source_catalog())?;
        cancel
            .check()
            .map_err(|_| CancellationReason::DeclarationCorrespondenceCancelled)?;
        Ok(self)
    }

    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(crate) fn claims_builtin_source(&self) -> bool {
        self.module_owners.iter().any(is_builtin_owner)
    }

    pub(super) fn registration_contract_key(&self) -> [usize; 5] {
        [
            Arc::as_ptr(&self.types) as usize,
            Arc::as_ptr(&self.traits) as usize,
            Arc::as_ptr(&self.declarations) as usize,
            Arc::as_ptr(&self.implementations) as usize,
            Arc::as_ptr(&self.authored) as usize,
        ]
    }

    pub(crate) fn overlaps_module_owners(&self, other: &Self) -> bool {
        !self.module_owners.is_disjoint(&other.module_owners)
    }

    pub(crate) fn foreign_to(mut self, owned: &Self) -> Result<Self, RuntimeError> {
        if self.checked.is_some() || owned.checked.is_some() {
            return Err(RuntimeError::metadata_conflict(
                "checked source headers are not executable dependencies",
            ));
        }
        remove_owned(&mut self.types, &owned.types);
        if !self.authored_types.is_empty() && !owned.types.is_empty() {
            Arc::make_mut(&mut self.authored_types).retain(|id, _| !owned.types.contains_key(id));
        }
        remove_owned(&mut self.traits, &owned.traits);
        remove_owned(&mut self.declarations, &owned.declarations);
        remove_owned(&mut self.implementations, &owned.implementations);
        remove_owned(&mut self.source_impls, &owned.source_impls);
        if !self.host_fields.is_disjoint(&owned.host_fields) {
            Arc::make_mut(&mut self.host_fields).retain(|field| !owned.host_fields.contains(field));
        }
        Arc::make_mut(&mut self.module_owners).retain(|owner| !owned.module_owners.contains(owner));
        if !owned.authored.is_empty() {
            let remaining = self
                .types
                .keys()
                .chain(self.traits.keys())
                .chain(self.source_impls.keys())
                .map(DefinitionId::module)
                .collect::<BTreeSet<_>>();
            Arc::make_mut(&mut self.authored).retain(|owner, _| {
                !owned.authored.contains_key(owner)
                    || self.module_owners.contains(owner)
                    || remaining.contains(owner)
            });
        }
        Ok(self)
    }
}

fn remove_owned<T: Clone>(
    records: &mut Arc<BTreeMap<DefinitionId, T>>,
    owned: &BTreeMap<DefinitionId, T>,
) {
    if !owned.is_empty() {
        let records = Arc::make_mut(records);
        for id in owned.keys() {
            records.remove(id);
        }
    }
}
