use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    mem,
    sync::Arc,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId,
        references::DefinitionReferenceError,
    },
};
use kagari_exec::declarations::{
    NativeDeclaration, TypeDeclaration,
    callable::CallableImplementation,
    executable::ExecutableModule,
    host::{HostFieldRef, host_value_function, host_value_method},
    native::is_foundation_provider,
    verify::validate_native_declarations,
};
use kagari_types::ty::{Ty, TyKind};
use thiserror::Error;

#[cfg(test)]
use crate::host::HostError;

use crate::{
    code::Bindings,
    host::{
        HostBindings, HostFault, HostField, HostFieldBinding, HostSchema, HostType,
        binding::{DynamicHostField, FieldCarrier, matches_sdk_declaration},
    },
    native::{
        binding::{
            IntoOperation, NativeBindings, NativeLinkFault, NativeLoanFn,
            host::HostFn,
            storage::{NativeStorageFault, StorageType, StorageUse, valid_storage},
        },
        bundled::CompactProviders,
        provider::{Callback, HostInputs, RecordContract},
        shared::collections::ViewStorage,
    },
    vm::conversion::{derive::RecordDefinition, named::RecordSchema, schema::RecordIdentity},
};

use super::Engine;

/// One-shot registration from provider contracts selected by the Rust host,
/// not from an application being linked. The borrowed indexes are discarded
/// when the canonical Compact bindings are sealed.
pub struct HostPackage<'a> {
    schemas: BTreeMap<&'a DefinitionId, &'a TypeDeclaration>,
    fields: BTreeSet<&'a HostFieldRef>,
    declarations: BTreeMap<&'a DefinitionId, &'a NativeDeclaration>,
    storage: BTreeMap<&'a DefinitionId, &'a TypeDeclaration>,
    record_storage: Vec<(DefinitionId, Vec<StorageUse>)>,
    callback_records: Vec<(DefinitionId, RecordIdentity)>,
    host: Option<HostBindings>,
    native: NativeBindings,
}

/// The authorized provider contracts could not be installed in the engine.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum InstallError {
    #[error("Host package installation cancelled")]
    Cancelled,

    #[error("duplicate Host package module {0}")]
    DuplicateModule(ModuleIdentity),

    #[error("invalid Host type or field contracts for {0}")]
    HostContracts(ModuleIdentity),

    #[error("invalid Native declarations for {0}")]
    NativeContracts(ModuleIdentity),

    #[error("cannot register Native storage {declaration:?}: {source}")]
    NativeStorage {
        declaration: DefinitionId,
        source: NativeStorageFault,
    },

    #[error("declaration {0:?} is not authorized by the Host package")]
    Undeclared(DefinitionId),

    #[error("invalid or duplicate record schema {0:?}")]
    RecordSchema(DefinitionId),

    #[error(
        "collection adapter {path} for record {}.{field} in {} requires a registered provider and an array of key/value pairs",
        .owner.name().unwrap_or("<unnamed>"), .owner.module()
    )]
    RecordCollection {
        owner: DefinitionId,
        field: &'static str,
        path: &'static str,
    },

    #[error("cannot register Host declaration {declaration:?}: {source}")]
    Host {
        declaration: DefinitionId,
        source: HostFault,
    },

    #[error("cannot register Native declaration {declaration:?}: {source}")]
    Native {
        declaration: DefinitionId,
        source: NativeLinkFault,
    },
}

impl<'a> HostPackage<'a> {
    /// Bind a checked closure only to its exact signature and receiver policy.
    pub fn bind_callback(
        &mut self,
        id: &DefinitionId,
        mut callback: Callback,
    ) -> Result<(), InstallError> {
        let authorized = self.declarations.get(id).ok_or_else(|| undeclared(id))?;
        let function = &authorized.function;
        // NativeBindings::insert compares the parameters and concrete provider
        // result. A callback must also match the public return type here.
        if !callback
            .values
            .storage
            .iter()
            .all(|usage| self.native.storage().admits(usage))
            || function.host_policy.as_ref() != callback.host_policy()
            || function.method_policy.receiver_access != callback.receiver()
            || function.signature.return_type != callback.signature().result
        {
            return Err(native_error(id, NativeLinkFault::Mismatch));
        }
        if let Some(host) = &callback.host {
            let storage = self.native.storage();
            let mismatch = || native_error(id, NativeLinkFault::Mismatch);
            let registry = |owner: &DefinitionId| {
                self.host
                    .as_ref()
                    .ok_or_else(|| host_error(owner, HostFault::MissingSchema))
            };
            match &host.inputs {
                HostInputs::Retained(hosts) => {
                    if !host_value_function(authorized, |id| storage.contains(id)) {
                        return Err(mismatch());
                    }
                    for (owner, payload) in hosts {
                        registry(owner)?
                            .check_sdk_payload(owner, *payload)
                            .map_err(|source| host_error(owner, source))?;
                    }
                }
                HostInputs::Loans { method, payloads } => {
                    let snapshot = |id: &DefinitionId| storage.is_snapshot(id);
                    let valid = if *method {
                        host_value_method(authorized, snapshot)
                    } else {
                        host_value_function(authorized, snapshot)
                    };
                    if !valid {
                        return Err(mismatch());
                    }
                    for &(index, payload) in payloads {
                        let Some(TyKind::Host(owner)) =
                            callback.signature().params.get(index).map(Ty::kind)
                        else {
                            return Err(mismatch());
                        };
                        registry(&owner.declaration)?
                            .check_payload(&owner.declaration, payload)
                            .map_err(|source| host_error(&owner.declaration, source))?;
                    }
                }
            }
        }
        // Records may be bound later. Only a successfully bound callback can
        // impose requirements on the completed installation.
        let records = mem::take(&mut callback.values.records);
        self.native
            .bind_operation((*authorized).clone(), callback.into_operation())
            .map_err(|source| native_error(id, source))?;
        self.callback_records.extend(records);
        Ok(())
    }

    /// Consume the same prepared schema graph used to declare SDK provider types.
    pub fn bind_record_contract(&mut self, contract: RecordContract) -> Result<(), InstallError> {
        let storage =
            self.native
                .records
                .bind_graph(&contract.root, contract.carrier, contract.derived)?;
        self.require_record_storage(contract.root, storage);
        Ok(())
    }

    /// Stage Rust's complete derived schema graph as exact script
    /// declarations. Linking checks it against the independently compiled owner.
    pub fn bind_derived_record<S: RecordSchema, T: RecordDefinition>(
        &mut self,
    ) -> Result<(), InstallError> {
        let root = S::declaration();
        let storage = self.native.records.bind_derived::<S, T>(&root)?;
        self.require_record_storage(root, storage);
        Ok(())
    }

    // Records may be staged before their Native declarations are installed.
    fn require_record_storage(&mut self, root: DefinitionId, storage: Vec<StorageUse>) {
        if !storage.is_empty() {
            self.record_storage.push((root, storage));
        }
    }

    /// Authorize an exact owned record schema independently of an artifact being linked.
    pub fn bind_record<S: RecordSchema>(
        &mut self,
        schema: TypeDeclaration,
    ) -> Result<(), InstallError> {
        let id = S::declaration();
        if self.native.records.bind::<S>(&id, schema) {
            Ok(())
        } else {
            Err(InstallError::RecordSchema(id))
        }
    }

    /// Validate local provider records before configuration, and publish no
    /// engine unless every authorized registration slot is bound. `R` can
    /// return installed schema handles for later typed Rust entry.
    pub fn install<R>(
        modules: &'a [ExecutableModule],
        cancel: &CancellationToken,
        configure: impl FnOnce(&mut Self) -> Result<R, InstallError>,
    ) -> Result<(Engine, R), InstallError> {
        Self::install_with_providers(CompactProviders::default(), modules, cancel, configure)
    }

    /// Extend an owned bundled installation with separately authorized Host
    /// and Native contracts. `modules` is trusted provider evidence selected
    /// by the embedder, not discovered from application imports. The custom
    /// package cannot claim existing registrations; failure returns no engine.
    pub fn install_with_providers<R>(
        providers: CompactProviders,
        modules: &'a [ExecutableModule],
        cancel: &CancellationToken,
        configure: impl FnOnce(&mut Self) -> Result<R, InstallError>,
    ) -> Result<(Engine, R), InstallError> {
        let mut package = Self::index(providers.into_native(), modules, cancel)?;
        let registered = configure(&mut package)?;
        Ok((Engine::new(package.seal(cancel)?), registered))
    }

    fn index(
        native: NativeBindings,
        modules: &'a [ExecutableModule],
        cancel: &CancellationToken,
    ) -> Result<Self, InstallError> {
        let mut schemas = BTreeMap::new();
        let mut fields = BTreeSet::new();
        let mut declarations = BTreeMap::new();
        let mut storage = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for module in modules {
            poll(cancel)?;
            if !seen.insert(&module.identity) {
                return Err(InstallError::DuplicateModule(module.identity.clone()));
            }
            for declaration in &module.native_storage {
                poll(cancel)?;
                let id = &declaration.declaration;
                if id.module() != &module.identity || !valid_storage(declaration, cancel) {
                    poll(cancel)?;
                    return Err(storage_error(id, NativeStorageFault::InvalidContract));
                }
                if native.storage().contains(id) || storage.insert(id, declaration).is_some() {
                    return Err(storage_error(id, NativeStorageFault::Duplicate));
                }
            }
            module.validate_host_fields(cancel).map_err(|error| {
                if matches!(error, DefinitionReferenceError::Cancelled) {
                    InstallError::Cancelled
                } else {
                    InstallError::HostContracts(module.identity.clone())
                }
            })?;
            if validate_native_declarations(&module.native_declarations, &module.identity, cancel)
                .is_err()
            {
                poll(cancel)?;
                return Err(InstallError::NativeContracts(module.identity.clone()));
            }
            schemas.extend(module.host_schemas.iter().map(|ty| (&ty.declaration, ty)));
            fields.extend(&module.host_fields);
            for declaration in &module.native_declarations {
                poll(cancel)?;
                let id = &declaration.declaration;
                if !matches!(&declaration.function.implementation, CallableImplementation::Native(binding) if binding == id)
                    || is_foundation_provider(id)
                {
                    return Err(InstallError::NativeContracts(module.identity.clone()));
                }
                if native.contains_declaration(id) {
                    return Err(native_error(id, NativeLinkFault::Duplicate));
                }
                declarations.insert(id, declaration);
            }
        }
        poll(cancel)?;
        Ok(Self {
            host: (!schemas.is_empty()).then(HostBindings::default),
            native,
            schemas,
            fields,
            declarations,
            storage,
            record_storage: Vec::new(),
            callback_records: Vec::new(),
        })
    }

    /// Register the Rust payload for an authorized Host declaration.
    pub fn bind_type<T: Any + Send>(
        &mut self,
        id: &DefinitionId,
    ) -> Result<Arc<HostSchema>, InstallError> {
        let declaration = self.schemas.get(id).ok_or_else(|| undeclared(id))?;
        self.host
            .as_mut()
            .expect("indexed Host type has a registry")
            .install_type::<T>((*declaration).clone())
            .map_err(|source| host_error(id, source))
    }

    /// Install a descriptor-selected Host schema without indexing by Rust type.
    pub fn bind_dynamic_host<T: Any + Send>(
        &mut self,
        id: &DefinitionId,
        fields: Vec<DynamicHostField<T>>,
    ) -> Result<(), InstallError> {
        self.bind_type::<T>(id)?;
        for field in fields {
            let field_id = id
                .child(DefinitionKind::Field, field.name(), 0)
                .ok()
                .and_then(|id| HostFieldRef::new(id).ok())
                .ok_or_else(|| host_error(id, HostFault::InvalidField))?;
            field
                .bind(self.field_registry(&field_id)?, &field_id)
                .map_err(|source| host_error(field_id.field(), source))?;
        }
        Ok(())
    }

    /// Install the payload and its derived adapters for this authorized declaration.
    pub fn bind_derived<T: HostType>(
        &mut self,
        id: &DefinitionId,
    ) -> Result<Arc<HostSchema>, InstallError> {
        self.bind_fields(id, T::host_fields())
    }

    /// Bind the SDK's projected fields and select this declaration for `T`
    /// in this installation. Low-level bindings do not participate in selection.
    pub fn bind_sdk_host_fields<T: HostType>(
        &mut self,
        id: &DefinitionId,
        fields: Vec<HostField<T>>,
    ) -> Result<Arc<HostSchema>, InstallError> {
        if !matches_sdk_declaration::<T>(id) {
            return Err(host_error(id, HostFault::SchemaMismatch));
        }
        // A caller may catch the error and continue to seal the package.
        if self
            .host
            .as_ref()
            .and_then(HostBindings::sdk_schema::<T>)
            .is_some()
        {
            return Err(host_error(id, HostFault::DuplicateSchema));
        }
        let schema = self.bind_fields(id, fields)?;
        self.host
            .as_mut()
            .expect("bound Host type has a registry")
            .index_sdk_schema(&schema)
            .map_err(|source| host_error(id, source))?;
        Ok(schema)
    }

    fn bind_fields<T: HostType>(
        &mut self,
        id: &DefinitionId,
        fields: Vec<HostField<T>>,
    ) -> Result<Arc<HostSchema>, InstallError> {
        let schema = self.bind_type::<T>(id)?;
        for field in fields {
            let field_id = id
                .child(DefinitionKind::Field, field.name, 0)
                .ok()
                .and_then(|id| HostFieldRef::new(id).ok())
                .ok_or_else(|| host_error(id, HostFault::InvalidField))?;
            (field.bind)(self.field_registry(&field_id)?, &field_id)
                .map_err(|source| host_error(field_id.field(), source))?;
        }
        Ok(schema)
    }

    /// Register an exact field adapter after binding the owning Host type.
    #[allow(
        private_bounds,
        reason = "only built-in Host field carriers are supported"
    )]
    pub fn bind_field<T: Any + Send, V: FieldCarrier>(
        &mut self,
        id: &HostFieldRef,
        adapter: HostFieldBinding<T, V>,
    ) -> Result<(), InstallError> {
        self.field_registry(id)?
            .bind_field(id, adapter)
            .map_err(|source| host_error(id.field(), source))
    }

    fn field_registry(&mut self, id: &HostFieldRef) -> Result<&mut HostBindings, InstallError> {
        if !self.fields.contains(id) {
            return Err(undeclared(id.field()));
        }
        Ok(self
            .host
            .as_mut()
            .expect("indexed Host field has a registry"))
    }

    /// Bind an authorized opaque Native type to an edge-free `NativeData`
    /// payload or a fixed `TracedNative` field. The storage tag remains private.
    #[allow(
        private_bounds,
        reason = "external payloads use NativeData and ManagedType"
    )]
    pub fn bind_native_storage<T: StorageType>(
        &mut self,
        id: &DefinitionId,
    ) -> Result<(), InstallError> {
        let declaration = self.storage.get(id).ok_or_else(|| undeclared(id))?;
        self.native
            .bind_storage::<T>(declaration)
            .map_err(|source| storage_error(id, source))
    }

    pub(crate) fn bind_view_storage(
        &mut self,
        view: ViewStorage,
        id: &DefinitionId,
    ) -> Result<(), InstallError> {
        let declaration = self.storage.get(id).ok_or_else(|| undeclared(id))?;
        self.native
            .bind_view(declaration, view)
            .map_err(|source| storage_error(id, source))
    }

    /// Bind a closed declaration to an inferred scalar function or `typed::<N>()`
    /// for a `NativeFn`. Host policies and receiver loans require their own
    /// registration methods.
    #[allow(
        private_bounds,
        reason = "only checked Native operations can be registered"
    )]
    pub fn bind_native<A>(
        &mut self,
        id: &DefinitionId,
        operation: impl IntoOperation<A>,
    ) -> Result<(), InstallError> {
        let authorized = self.declarations.get(id).ok_or_else(|| undeclared(id))?;
        if authorized.function.host_policy.is_some()
            || authorized.function.method_policy.receiver_access.is_some()
        {
            return Err(native_error(id, NativeLinkFault::Unsupported));
        }
        self.native
            .bind_operation((*authorized).clone(), operation)
            .map_err(|source| native_error(id, source))
    }

    /// Install an edge-free Native receiver loan. The linker checks its exact
    /// access, payload, and instantiated signature against the authored contract.
    pub fn bind_native_loan<N: NativeLoanFn>(
        &mut self,
        id: &DefinitionId,
    ) -> Result<(), InstallError> {
        let authorized = self.declarations.get(id).ok_or_else(|| undeclared(id))?;
        if authorized.function.host_policy.is_some()
            || authorized.function.method_policy.receiver_access.is_none()
        {
            return Err(native_error(id, NativeLinkFault::Unsupported));
        }
        self.native
            .bind_loan::<N>((*authorized).clone())
            .map_err(|source| native_error(id, source))
    }

    /// Bind a Native callback with the exact validated Host passing policy.
    pub fn bind_host_native<N: HostFn>(&mut self, id: &DefinitionId) -> Result<(), InstallError> {
        let authorized = self.declarations.get(id).ok_or_else(|| undeclared(id))?;
        self.native
            .bind_host::<N>((*authorized).clone(), self.host.as_ref())
            .map_err(|source| native_error(id, source))
    }

    #[cfg(test)]
    pub(crate) fn bind_host_text(
        &mut self,
        id: &DefinitionId,
        sink: impl Fn(&str, &CancellationToken) -> Result<(), HostError> + Send + Sync + 'static,
    ) -> Result<(), InstallError> {
        let authorized = self.declarations.get(id).ok_or_else(|| undeclared(id))?;
        self.native
            .bind_host_text((*authorized).clone(), sink)
            .map_err(|source| native_error(id, source))
    }

    fn seal(self, cancel: &CancellationToken) -> Result<Bindings, InstallError> {
        if let Some(host) = &self.host {
            for id in self.schemas.into_keys() {
                poll(cancel)?;
                if !host.contains_type(id) {
                    return Err(host_error(id, HostFault::MissingSchema));
                }
            }
            for field in self.fields {
                poll(cancel)?;
                if !host.contains_field(field) {
                    return Err(host_error(field.field(), HostFault::MissingFieldBinding));
                }
            }
        }
        for id in self.storage.into_keys() {
            poll(cancel)?;
            if !self.native.storage().contains(id) {
                return Err(storage_error(id, NativeStorageFault::Missing));
            }
        }
        for (root, storage) in self.record_storage {
            for usage in storage {
                poll(cancel)?;
                if !self.native.storage().admits(&usage) {
                    return Err(InstallError::RecordSchema(root));
                }
            }
        }
        for (id, identity) in self.callback_records {
            poll(cancel)?;
            if self.native.records.definition(&id, identity).is_none() {
                return Err(InstallError::RecordSchema(id));
            }
        }
        for id in self.declarations.into_keys() {
            poll(cancel)?;
            if !self.native.contains_declaration(id) {
                return Err(native_error(id, NativeLinkFault::Missing));
            }
        }
        poll(cancel)?;
        Ok(Bindings {
            host: self.host.map(Arc::new),
            native: (!self.native.is_empty()).then(|| Arc::new(self.native)),
        })
    }
}

fn poll(cancel: &CancellationToken) -> Result<(), InstallError> {
    cancel.check().map_err(|_| InstallError::Cancelled)
}

fn undeclared(id: &DefinitionId) -> InstallError {
    InstallError::Undeclared(id.clone())
}

fn host_error(id: &DefinitionId, source: HostFault) -> InstallError {
    InstallError::Host {
        declaration: id.clone(),
        source,
    }
}

fn storage_error(id: &DefinitionId, source: NativeStorageFault) -> InstallError {
    InstallError::NativeStorage {
        declaration: id.clone(),
        source,
    }
}

fn native_error(id: &DefinitionId, source: NativeLinkFault) -> InstallError {
    InstallError::Native {
        declaration: id.clone(),
        source,
    }
}
