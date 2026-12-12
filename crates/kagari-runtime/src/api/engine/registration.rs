use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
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
    NativeDeclaration, TypeDeclaration, callable::CallableImplementation,
    executable::ExecutableModule, host::HostFieldRef, verify::validate_native_declarations,
};
use kagari_exec::native_import::foundation::FoundationNative;
use thiserror::Error;

#[cfg(test)]
use crate::host::HostError;

use crate::{
    code::Bindings,
    heap::storage::native::NativePayload,
    host::{
        HostBindings, HostFault, HostFieldBinding, HostSchema, HostType, binding::FieldCarrier,
    },
    native::{
        binding::{
            NativeBindings, NativeFn, NativeLinkFault, NativeLoanFn, ReferenceType,
            host::HostFn,
            scalar::ScalarOperation,
            storage::{GenericLane, NativeStorageFault, valid_storage},
        },
        bundled::CompactProviders,
        generic::{GenericAdapter, GenericNativeFn},
        payload::NativeData,
    },
    vm::dto::{derive::DtoDefinition, named::DtoSchema},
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

    #[error("invalid or duplicate DTO schema {0:?}")]
    DtoSchema(DefinitionId),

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
    /// Stage Rust's complete derived schema graph as ordinary writable script
    /// declarations. Linking checks it against the independently compiled owner.
    pub fn bind_derived_dto<S: DtoSchema, T: DtoDefinition>(&mut self) -> Result<(), InstallError> {
        self.native.dtos.bind_derived::<S, T>(&S::declaration())
    }

    /// Authorize an exact owned DTO schema independently of an artifact being linked.
    pub fn bind_dto<S: DtoSchema>(&mut self, schema: TypeDeclaration) -> Result<(), InstallError> {
        let id = S::declaration();
        if self.native.dtos.bind::<S>(&id, schema) {
            Ok(())
        } else {
            Err(InstallError::DtoSchema(id))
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
                    || FoundationNative::for_id(id).is_some()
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

    /// Install the payload and its derived adapters for this authorized declaration.
    pub fn bind_derived<T: HostType>(
        &mut self,
        id: &DefinitionId,
    ) -> Result<Arc<HostSchema>, InstallError> {
        let schema = self.bind_type::<T>(id)?;
        for field in T::host_fields() {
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

    /// Bind an authorized opaque Native type to edge-free `NativeData` with
    /// the exact `ManagedType` target. The storage tag remains private.
    #[allow(
        private_bounds,
        reason = "external payloads use NativeData and ManagedType"
    )]
    pub fn bind_native_storage<T: NativePayload + ReferenceType>(
        &mut self,
        id: &DefinitionId,
    ) -> Result<(), InstallError> {
        let declaration = self.storage.get(id).ok_or_else(|| undeclared(id))?;
        self.native
            .bind_storage::<T>(declaration)
            .map_err(|source| storage_error(id, source))
    }

    /// Bind an authorized open-generic Native storage declaration. The one
    /// registered lane schema determines the layout of every concrete application.
    pub fn bind_generic_storage<T: NativeData>(
        &mut self,
        id: &DefinitionId,
        lanes: &'static [GenericLane],
    ) -> Result<(), InstallError> {
        let declaration = self.storage.get(id).ok_or_else(|| undeclared(id))?;
        self.native
            .bind_generic_storage::<T>(declaration, lanes)
            .map_err(|source| storage_error(id, source))
    }

    /// Install a scoped adapter whose captured configuration belongs to this engine.
    pub fn bind_configured_native(
        &mut self,
        id: &DefinitionId,
        adapter: GenericAdapter,
    ) -> Result<(), InstallError> {
        let declaration = self.declarations.get(id).ok_or_else(|| undeclared(id))?;
        self.native
            .bind_configured((*declaration).clone(), adapter)
            .map_err(|source| native_error(id, source))
    }

    /// Bind a single checked Rust thunk for an authorized open-generic declaration.
    pub fn bind_generic_native<N: GenericNativeFn>(
        &mut self,
        id: &DefinitionId,
    ) -> Result<(), InstallError> {
        let declaration = self.declarations.get(id).ok_or_else(|| undeclared(id))?;
        self.native
            .bind_generic::<N>((*declaration).clone())
            .map_err(|source| native_error(id, source))
    }

    /// Install an ordinary function over up to four scalar arguments.
    /// The exact parameter types and scalar or optional scalar result are
    /// inferred from the Rust function. Returning `Result<T, NativeFault>`
    /// preserves the scalar success type and reports errors as Native faults.
    /// The declaration must be authorized without a Host policy or receiver loan.
    #[allow(
        private_bounds,
        reason = "scalar adapters use the sealed Native carrier decoders"
    )]
    pub fn bind_scalar<A>(
        &mut self,
        id: &DefinitionId,
        operation: impl ScalarOperation<A>,
    ) -> Result<(), InstallError> {
        let authorized = self.ordinary_native(id)?;
        self.native
            .bind_owned(authorized, operation.adapter())
            .map_err(|source| native_error(id, source))
    }

    /// Install a policy-free typed Rust thunk. The actual instantiated carrier
    /// signature, including any concrete result adaptation, is checked at link.
    pub fn bind_native<N: NativeFn>(&mut self, id: &DefinitionId) -> Result<(), InstallError> {
        let authorized = self.ordinary_native(id)?;
        self.native
            .bind::<N>(authorized)
            .map_err(|source| native_error(id, source))
    }

    fn ordinary_native(&self, id: &DefinitionId) -> Result<NativeDeclaration, InstallError> {
        let authorized = self.declarations.get(id).ok_or_else(|| undeclared(id))?;
        if authorized.function.host_policy.is_some()
            || authorized.function.method_policy.receiver_access.is_some()
        {
            return Err(native_error(id, NativeLinkFault::Unsupported));
        }
        Ok((*authorized).clone())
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
