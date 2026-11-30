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
        map::DefinitionContext,
        metadata::DefinitionMetadata,
        scoped::RemapDefinitions,
        table::{DefinitionId, DefinitionTable},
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

/// One module's checked source facts; all IDs belong to `definitions`.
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
pub struct CheckedSourceModule<'a> {
    pub identity: ModuleIdentity,
    pub definitions: &'a DefinitionTable,
    pub types: Vec<TypeDef>,
    pub traits: Vec<TraitDef>,
    pub implementations: Vec<(DefinitionId, ImplDecl)>,
    pub native_signatures: Vec<FnDecl>,
}

impl DeclarationCatalog {
    /// Adopt a checked provider closure into a single authoring catalog.
    ///
    /// Rejects duplicate owners or declarations, invalid scoped identities and
    /// invalid declaration shapes. This does not publish executable evidence.
    pub fn from_checked_source<'a>(
        modules: impl IntoIterator<Item = CheckedSourceModule<'a>>,
        cancel: &CancellationToken,
    ) -> NativeResult<Self> {
        let context = DefinitionContext::new().map_err(conflict)?;
        let mut catalog = Self::in_context(context.clone());
        for module in modules {
            check_cancel(cancel)?;
            catalog.insert_checked_source(module, &context, cancel)?;
        }
        catalog.collect_implicit_definitions()?;
        catalog.receiver_owners(None)?;
        check_cancel(cancel)?;
        Ok(catalog)
    }

    /// Scope for adopting checked signatures and configuring their additional Host facts.
    pub fn definition_context(&self) -> &DefinitionContext {
        self.types.context()
    }

    fn insert_checked_source(
        &mut self,
        module: CheckedSourceModule<'_>,
        context: &DefinitionContext,
        cancel: &CancellationToken,
    ) -> NativeResult<()> {
        let CheckedSourceModule {
            identity,
            definitions,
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
        let root = context.intern_root(&identity).map_err(conflict)?;
        for ty in types {
            let id = local_id(definitions, &identity, ty.kind.definition_kind(), &ty.name)?;
            let id = adopt_id(id, definitions, context)?;
            let ty = adopt(ty, definitions, context, cancel)?;
            if self.types.get_id(id).is_some() {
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
            if !type_definition_valid(&shape, id, cancel, &self.definitions()) {
                return Err(conflict("invalid checked source type"));
            }
            self.insert_type(id, ty)?;
        }
        for contract in traits {
            let source = local_id(
                definitions,
                &identity,
                DefinitionKind::Trait,
                &contract.name,
            )?;
            let id = adopt_id(source, definitions, context)?;
            let contract = adopt(contract, definitions, context, cancel)?;
            for method in &contract.methods {
                let method_id = definitions
                    .lookup_child(source, DefinitionKind::Method, &method.name, 0)
                    .ok_or_else(|| conflict("missing checked trait method identity"))?;
                adopt_id(method_id, definitions, context)?;
            }
            let mut shape = contract.clone();
            for method in &mut shape.methods {
                allow_unconfigured_host(method);
            }
            if self.traits.get_id(id).is_some()
                || !trait_valid(&shape, id, cancel, &self.definitions())
            {
                return Err(conflict("duplicate or invalid checked source trait"));
            }
            self.insert(id, contract)?;
        }
        for (id, implementation) in implementations {
            let id = adopt_id(id, definitions, context)?;
            let implementation = adopt(implementation, definitions, context, cancel)?;
            let table = self.definitions();
            if table.parent(id) != Ok(Some(root))
                || !table.resolve(id).is_ok_and(|view| {
                    view.last()
                        .is_some_and(|part| part.kind == DefinitionKind::Impl)
                })
                || self.implementations.get_id(id).is_some()
                || implementation.trait_type.as_ref().is_some_and(|interface| {
                    trait_impl_orphan_error(
                        &identity,
                        &table,
                        interface.declaration,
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
                        parameter.owner == id && parameter.position == position
                    })
                || !native_bounds_valid(
                    &implementation.bounds,
                    &implementation.generic_params,
                    cancel,
                    &table,
                )
                || !types_in_scope(
                    [&implementation.for_type],
                    &implementation.generic_params,
                    cancel,
                    &table,
                )
            {
                return Err(conflict(
                    "duplicate or invalid checked source implementation",
                ));
            }
            self.insert_implementation(id, &implementation)?;
        }
        for function in native_signatures {
            let function = adopt(function, definitions, context, cancel)?;
            let CallableImplementation::Native(declaration) = function.implementation else {
                return Err(conflict("expected a checked source Native signature"));
            };
            let declaration = NativeDeclaration {
                declaration,
                function,
                path_operation: None,
                concrete_result: None,
                callable_requirements: vec![],
            };
            if self.declarations.get_id(declaration.declaration).is_some() {
                return Err(conflict("duplicate checked source Native signature"));
            }
            let mut shape = declaration.clone();
            allow_unconfigured_host(&mut shape.function);
            validate_native_declarations(
                slice::from_ref(&shape),
                &identity,
                &self.definitions(),
                cancel,
            )
            .map_err(|error| {
                conflict(format!(
                    "invalid checked source Native signature: {error:?}"
                ))
            })?;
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

fn local_id(
    definitions: &DefinitionTable,
    identity: &ModuleIdentity,
    kind: DefinitionKind,
    name: &str,
) -> NativeResult<DefinitionId> {
    definitions
        .lookup_root(identity)
        .and_then(|root| definitions.lookup_child(root, kind, name, 0))
        .ok_or_else(|| {
            conflict(format!(
                "missing checked source identity: {identity}::{name}"
            ))
        })
}

fn adopt_id(
    id: DefinitionId,
    definitions: &DefinitionTable,
    context: &DefinitionContext,
) -> NativeResult<DefinitionId> {
    let path = definitions.resolve(id).map_err(conflict)?.to_path();
    context.intern(&path).map_err(conflict)
}

pub(crate) fn adopt<T: RemapDefinitions>(
    records: T,
    definitions: &DefinitionTable,
    context: &DefinitionContext,
    cancel: &CancellationToken,
) -> NativeResult<T> {
    DefinitionMetadata::checked(definitions.clone(), records, cancel)
        .and_then(|records| records.import_into(context, cancel))
        .map(DefinitionMetadata::into_records)
        .map_err(|error| match check_cancel(cancel) {
            Err(cancelled) => cancelled,
            Ok(()) => conflict(error),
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
