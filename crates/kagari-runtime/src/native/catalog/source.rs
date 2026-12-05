//! Checked source headers used for authoring before a provider is sealed.

mod shape;

use crate::{
    error::{
        RuntimeError,
        reason::{CancellationReason, ErrorReason},
    },
    native::{binding::NativeResult, catalog::DeclarationCatalog},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
};
use kagari_types::declaration::{FnDecl, ImplDecl, TraitDef, TypeDef};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// One module's checked source declarations and implementation facts.
///
/// Native signatures pair local authored targets with their standalone signatures,
/// including enclosing binders and bounds. Do not include inherited placements.
/// Each impl ID identifies its source block, not its position in `implementations`.
/// The analysis caller establishes source provenance; none of these records
/// selects a Rust adapter or provides Host or Native storage policy.
pub struct CheckedSourceModule {
    pub identity: ModuleIdentity,
    pub types: Vec<TypeDef>,
    pub traits: Vec<TraitDef>,
    pub implementations: Vec<(DefinitionId, ImplDecl)>,
    pub native_signatures: Vec<(DefinitionId, FnDecl)>,
}

#[derive(Debug, Default)]
pub(in crate::native) struct CheckedSource {
    pub(in crate::native) types: BTreeMap<DefinitionId, TypeDef>,
    pub(in crate::native) traits: BTreeMap<DefinitionId, TraitDef>,
    pub(in crate::native) implementations: BTreeMap<DefinitionId, ImplDecl>,
    pub(in crate::native) native_signatures: BTreeMap<DefinitionId, FnDecl>,
    // Values are not semantic headers. Only the verified-image entry carries
    // already verified associated constant defaults into the sealed contracts.
    pub(in crate::native) verified_const_defaults: BTreeMap<DefinitionId, String>,
}

impl DeclarationCatalog {
    /// Collect checked source headers for authoring and later installation.
    ///
    /// Rejects duplicate owners or definitions and malformed declaration shapes.
    /// This does not add executable contracts to the catalog.
    pub fn from_checked_source(
        modules: impl IntoIterator<Item = CheckedSourceModule>,
        cancel: &CancellationToken,
    ) -> NativeResult<Self> {
        let mut catalog = Self::default();
        let mut checked = CheckedSource::default();
        for module in modules {
            check_cancel(cancel)?;
            if !Arc::make_mut(&mut catalog.module_owners).insert(module.identity.clone()) {
                return Err(conflict(format!(
                    "duplicate checked source module: {}",
                    module.identity
                )));
            }
            checked.insert_module(module, cancel)?;
        }
        check_cancel(cancel)?;
        catalog.checked = Some(Arc::new(checked));
        Ok(catalog)
    }

    /// The checked type header, or the policy-free projection of a complete contract.
    pub fn type_header(&self, id: &DefinitionId) -> NativeResult<TypeDef> {
        self.checked
            .as_deref()
            .and_then(|checked| checked.types.get(id).cloned())
            .or_else(|| self.types.get(id).map(|record| record.semantic()))
            .ok_or_else(|| conflict("unknown native type declaration"))
    }

    /// The checked trait header, or the policy-free projection of a complete contract.
    pub fn trait_header(&self, id: &DefinitionId) -> NativeResult<TraitDef> {
        self.checked
            .as_deref()
            .and_then(|checked| checked.traits.get(id).cloned())
            .or_else(|| self.traits.get(id).map(|record| record.semantic()))
            .ok_or_else(|| conflict("unknown native trait declaration"))
    }
}

impl CheckedSource {
    fn insert_module(
        &mut self,
        module: CheckedSourceModule,
        cancel: &CancellationToken,
    ) -> NativeResult<()> {
        let root = DefinitionId::root(module.identity).map_err(conflict)?;
        let mut names = BTreeSet::new();
        for ty in module.types {
            check_record_limits(&ty, cancel)?;
            let id = root
                .child(ty.kind.definition_kind(), &ty.name, 0)
                .map_err(conflict)?;
            if !shape::type_valid(&id, &ty, cancel) || !names.insert(ty.name.clone()) {
                check_cancel(cancel)?;
                return Err(conflict("duplicate or invalid checked source type"));
            }
            self.types.insert(id, ty);
        }
        for tr in module.traits {
            check_record_limits(&tr, cancel)?;
            let id = root
                .child(DefinitionKind::Trait, &tr.name, 0)
                .map_err(conflict)?;
            if !shape::trait_valid(&id, &tr, cancel) || !names.insert(tr.name.clone()) {
                check_cancel(cancel)?;
                return Err(conflict("duplicate or invalid checked source trait"));
            }
            self.traits.insert(id, tr);
        }
        for (id, implementation) in module.implementations {
            check_record_limits(&implementation, cancel)?;
            if self.implementations.len() >= 4096
                || self.implementations.contains_key(&id)
                || !shape::implementation_valid(&root, &id, &implementation, cancel)
            {
                check_cancel(cancel)?;
                return Err(conflict(
                    "duplicate or invalid checked source implementation",
                ));
            }
            self.implementations.insert(id, implementation);
        }
        for (id, function) in module.native_signatures {
            check_record_limits(&function, cancel)?;
            if self.native_signatures.contains_key(&id)
                || !shape::native_valid(&root, &id, &function, cancel)
            {
                check_cancel(cancel)?;
                return Err(conflict(
                    "duplicate or invalid checked source Native signature",
                ));
            }
            self.native_signatures.insert(id, function);
        }
        Ok(())
    }
}

// The input is an editable provider projection, not a wire-decoded or verified
// artifact. Keep bounded, cancellable traversal even for records not used by a binding.
pub(in crate::native) fn check_record_limits(
    record: &impl DefinitionReferences,
    cancel: &CancellationToken,
) -> NativeResult<()> {
    record
        .visit_definition_ids(&mut |_| Ok(()), cancel)
        .map_err(|error| match error {
            DefinitionReferenceError::Cancelled => RuntimeError::new(ErrorReason::Cancelled(
                CancellationReason::DeclarationCorrespondenceCancelled,
            )),
            other => conflict(other),
        })
}

pub(crate) fn check_cancel(cancel: &CancellationToken) -> NativeResult<()> {
    cancel.check().map_err(|_| {
        RuntimeError::new(ErrorReason::Cancelled(
            CancellationReason::DeclarationCorrespondenceCancelled,
        ))
    })
}

pub(crate) fn conflict(error: impl ToString) -> RuntimeError {
    RuntimeError::metadata_conflict(error.to_string())
}
