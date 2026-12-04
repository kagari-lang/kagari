//! Project checked source facts into the Native authoring catalog, without callbacks.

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
use kagari_types::{
    callable::CallableImplementation,
    declaration::{
        FnDecl, NativeDeclaration, TraitDef, TypeDef, TypeDefKind,
        host::{
            HostCallPolicy, HostFieldPolicy, HostPassingStyle, PathAccess, requires_host_policy,
        },
        module::ImplDecl,
        ownership::trait_impl_orphan_error,
        verify::{
            native_bounds_valid, trait_valid, type_definition_valid, types_in_scope,
            validate_native_declarations,
        },
    },
};
use std::{slice, sync::Arc};

/// One module's checked source declarations and implementation facts.
///
/// Include local Native signatures (not inherited method placements), nominal
/// schemas and the implementation headers needed to prove callable contracts.
/// An impl's ID is its source identity, not its index in `implementations`.
/// For a checked Host type, pass `TypeDefKind::Host` with the source fields and
/// no field policies. Its policy value is ignored until a schema is installed.
/// For a storage-backed Native type, use `TypeDefKind::NativeStorage` with its
/// exact portable layout and generic binder. That tag does not supply a Rust
/// payload or grant storage authority.
/// Checking source provenance and obtaining these facts belong to the analysis caller.
pub struct CheckedSourceModule {
    pub identity: ModuleIdentity,
    pub types: Vec<TypeDef>,
    pub traits: Vec<TraitDef>,
    pub implementations: Vec<(DefinitionId, ImplDecl)>,
    pub native_signatures: Vec<FnDecl>,
}

impl DeclarationCatalog {
    /// Project a checked provider closure into a single authoring catalog.
    ///
    /// Rejects duplicate owners or declarations, invalid identities and
    /// invalid declaration shapes. This does not publish executable evidence.
    pub fn from_checked_source(
        modules: impl IntoIterator<Item = CheckedSourceModule>,
        cancel: &CancellationToken,
    ) -> NativeResult<Self> {
        let mut catalog = Self::default();
        for module in modules {
            check_cancel(cancel)?;
            catalog.insert_checked_source(module, cancel)?;
        }
        catalog.receiver_owners(None)?;
        check_cancel(cancel)?;
        Ok(catalog)
    }

    fn insert_checked_source(
        &mut self,
        module: CheckedSourceModule,
        cancel: &CancellationToken,
    ) -> NativeResult<()> {
        let CheckedSourceModule {
            identity,
            types,
            traits,
            implementations,
            native_signatures,
        } = module;
        if !Arc::make_mut(&mut self.module_owners).insert(identity.clone()) {
            return Err(conflict(format!(
                "duplicate checked source module: {identity}"
            )));
        }
        let root = DefinitionId::root(identity.clone()).map_err(conflict)?;
        for ty in types {
            check_record_limits(&ty, cancel)?;
            let id = root
                .child(ty.kind.definition_kind(), &ty.name, 0)
                .map_err(conflict)?;
            if self.types.contains_key(&id) {
                return Err(conflict("duplicate checked source type"));
            }
            let mut shape = ty.clone();
            if matches!(ty.kind, TypeDefKind::Host(_)) {
                for field in &mut shape.fields {
                    if field.host_policy.is_some() {
                        return Err(conflict("checked source cannot supply Host field policies"));
                    }
                    field.host_policy = Some(HostFieldPolicy {
                        readable: false,
                        path_access: PathAccess::None,
                    });
                }
            }
            if !type_definition_valid(&shape, &id, cancel) {
                return Err(conflict("invalid checked source type"));
            }
            self.insert_type(id, ty)?;
        }
        for contract in traits {
            check_record_limits(&contract, cancel)?;
            let id = root
                .child(DefinitionKind::Trait, &contract.name, 0)
                .map_err(conflict)?;
            let mut shape = contract.clone();
            for method in &mut shape.methods {
                allow_unconfigured_host(method);
            }
            if self.traits.contains_key(&id) || !trait_valid(&shape, &id, cancel) {
                return Err(conflict("duplicate or invalid checked source trait"));
            }
            self.insert(id, contract)?;
        }
        for (id, implementation) in implementations {
            check_record_limits(&implementation, cancel)?;
            if id.parent() != Some(&root)
                || id.kind() != Some(DefinitionKind::Impl)
                || self.implementations.contains_key(&id)
                || implementation.trait_type.as_ref().is_some_and(|interface| {
                    trait_impl_orphan_error(
                        &identity,
                        &interface.declaration,
                        &implementation.for_type,
                        &interface.arguments,
                    )
                    .is_some()
                })
                || !implementation
                    .generic_params
                    .iter()
                    .enumerate()
                    .all(|(position, parameter)| {
                        parameter.owner.authored() == Some(&id) && parameter.position == position
                    })
                || !native_bounds_valid(
                    &implementation.bounds,
                    &implementation.generic_params,
                    cancel,
                )
                || !types_in_scope(
                    [&implementation.for_type],
                    &implementation.generic_params,
                    cancel,
                )
            {
                return Err(conflict(
                    "duplicate or invalid checked source implementation",
                ));
            }
            self.insert_implementation(id, &implementation)?;
        }
        for function in native_signatures {
            check_record_limits(&function, cancel)?;
            let CallableImplementation::Native(declaration) = &function.implementation else {
                return Err(conflict("expected a checked source Native signature"));
            };
            let declaration = NativeDeclaration {
                declaration: declaration.clone(),
                function,
                path_operation: None,
                concrete_result: None,
                callable_requirements: vec![],
            };
            if self.declarations.contains_key(&declaration.declaration) {
                return Err(conflict("duplicate checked source Native signature"));
            }
            let mut shape = declaration.clone();
            allow_unconfigured_host(&mut shape.function);
            validate_native_declarations(slice::from_ref(&shape), &identity, cancel).map_err(
                |error| {
                    conflict(format!(
                        "invalid checked source Native signature: {error:?}"
                    ))
                },
            )?;
            self.insert_declaration(declaration)?;
        }
        Ok(())
    }
}

// A checked signature has no Rust policy yet. Use only the least-capable
// owned passing for shape validation; the synthesized policy is never retained.
fn allow_unconfigured_host(function: &mut FnDecl) {
    if requires_host_policy(function) && function.host_policy.is_none() {
        function.host_policy = Some(HostCallPolicy {
            passing: vec![HostPassingStyle::Owned; function.params.len()],
            effects: Default::default(),
        });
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
