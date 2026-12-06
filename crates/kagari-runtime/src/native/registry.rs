//! Validate registrations and prepare concrete entries/callables before execution.

mod authored;
mod dependencies;
mod forwarding;
mod foundation;
mod matching;
mod scripts;
#[cfg(test)]
mod tests;
use crate::{
    error::RuntimeError,
    host::{HostPathAdapter, path_fingerprint::AdmittedPaths},
    metadata::native::MetadataSnapshot,
    module::VerifiedProgram,
    native::{
        binding::{BindingEntry, LinkedNativeFunction, NativeBinding, NativeResult},
        catalog::DeclarationCatalog,
        context::{CallableOwner, LinkedCallable, LinkedOperation},
        host::path::LinkedPathOperation,
        result::LinkedResultAdapter,
        storage::NativeStorage,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    instruction::NativeImportId,
    module::{BytecodeModule, CallableTarget},
    program::ModuleRef,
};
use kagari_exec::{
    builtin_bridges::RuntimePrimitive,
    call_contracts::witness::OperationWitness,
    declarations::{
        NativeDeclaration, TraitDef, callable::CallableImplementation,
        verify::validate_native_declarations,
    },
    native_import::{
        NativeImport,
        callables::{NativeCallableApplication, NativeCallableOrigin},
        foundation::FoundationNative,
    },
};
use kagari_types::{
    callable::Signature,
    language::{Protocol, binding::future_declaration},
    ty::TyKind,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    slice,
    sync::{Arc, OnceLock},
};

#[derive(Debug, Clone)]
pub(crate) struct BindingRegistration {
    pub(crate) declarations: Vec<NativeDeclaration>,
    pub(crate) binding: NativeBinding,
    pub(crate) required_catalog: DeclarationCatalog,
}

impl BindingRegistration {
    pub(crate) fn new(
        declarations: Vec<NativeDeclaration>,
        binding: NativeBinding,
        required_catalog: DeclarationCatalog,
    ) -> Self {
        Self {
            declarations,
            binding,
            required_catalog,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NativeRegistry {
    pub(crate) metadata: MetadataSnapshot,
    entries: BTreeMap<DefinitionId, Arc<BindingRegistration>>,
    declaration_bindings: BTreeMap<DefinitionId, DefinitionId>,
    pub(crate) storage: BTreeMap<DefinitionId, NativeStorage>,
    pub(crate) catalog: DeclarationCatalog,
    // Source shapes support subsequent installation validation but are never providers.
    pub(super) source_validation: Option<DeclarationCatalog>,
    scripts: BTreeMap<DefinitionId, scripts::InstalledScript>,
    authored_requirements: BTreeMap<ModuleIdentity, DeclarationCatalog>,
    pub(crate) path_bindings: BTreeMap<DefinitionId, Vec<HostPathAdapter>>,
    pub(super) required_source_traits: BTreeMap<DefinitionId, BTreeSet<DefinitionId>>,
    pinned_source_traits: BTreeMap<DefinitionId, TraitDef>,
    // Only declarations published by providers, never their foreign requirements.
    pub(crate) owned_traits: HashSet<DefinitionId>,
}

impl Default for NativeRegistry {
    fn default() -> Self {
        let catalog = DeclarationCatalog::default();
        let storage = BTreeMap::from([(future_declaration(), NativeStorage::future())]);
        Self {
            metadata: MetadataSnapshot::default(),
            scripts: BTreeMap::new(),
            authored_requirements: BTreeMap::new(),
            owned_traits: HashSet::new(),
            entries: BTreeMap::new(),
            declaration_bindings: BTreeMap::new(),
            storage,
            required_source_traits: BTreeMap::new(),
            pinned_source_traits: BTreeMap::new(),
            source_validation: None,
            path_bindings: BTreeMap::new(),
            catalog,
        }
    }
}

/// One cold link/revalidation pass over a fixed program and immutable registry.
/// The registry owns every keyed Arc for the entire pass; keys cannot be recycled.
/// A new pass starts empty, so no authority crosses publication or recipients.
#[derive(Default)]
pub(crate) struct DependencyValidation {
    catalogs: HashSet<([usize; 5], bool, ModuleIdentity)>,
}

impl DependencyValidation {
    fn validate(
        &mut self,
        required: &DeclarationCatalog,
        program: &VerifiedProgram,
        provider: &BytecodeModule,
        checked_source: bool,
    ) -> NativeResult<()> {
        let key = (
            required.registration_contract_key(),
            checked_source,
            provider.identity.clone(),
        );
        if !self.catalogs.contains(&key) {
            dependencies::validate(required, program, provider, checked_source)?;
            self.catalogs.insert(key);
        }
        Ok(())
    }
}

impl NativeRegistry {
    pub(super) fn pin_source_trait(
        &mut self,
        id: DefinitionId,
        abi: &TraitDef,
    ) -> NativeResult<()> {
        if let Some(prior) = self.pinned_source_traits.get(&id) {
            if prior != abi {
                return Err(RuntimeError::metadata_conflict(
                    "conflicting verified source trait contracts",
                ));
            }
        } else {
            self.pinned_source_traits.insert(id, abi.clone());
        }
        Ok(())
    }

    /// Validate carried declarations before publication, including unused entries.
    pub(crate) fn validate_installed_contracts(
        &self,
        module: &BytecodeModule,
        program: &VerifiedProgram,
    ) -> NativeResult<()> {
        if let Some(required) = self.authored_requirements.get(&module.identity) {
            authored::validate(required, module, program)?;
        }
        if let Some(expected) = DefinitionId::root(module.identity.clone())
            .ok()
            .and_then(|root| self.required_source_traits.get(&root))
            && !expected.is_empty()
        {
            let required = self
                .authored_requirements
                .get(&module.identity)
                .expect("source pins retain their verified contracts");
            dependencies::validate_expected_traits(expected, &required.traits, module)?;
        }
        dependencies::validate_installed_traits(&self.catalog, &self.pinned_source_traits, module)?;
        dependencies::validate_installed_values(
            &self.catalog,
            self.source_validation.as_ref(),
            module,
            program,
        )?;
        self.validate_forwarding(module)?;
        self.validate_scripts(module, program)?;
        for declaration in &module.native_declarations {
            let CallableImplementation::Native(binding) = &declaration.function.implementation
            else {
                return Err(RuntimeError::module_validation(
                    "native declaration lacks an installed binding",
                ));
            };
            if let Some(entry) = FoundationNative::for_id(&declaration.declaration) {
                if !entry.declaration_matches(declaration)
                    || !entry.schema_matches(&module.identity, &module.public_items)
                {
                    return Err(RuntimeError::module_validation(
                        "invalid foundation native declaration",
                    ));
                }
                continue;
            }
            let entry = self
                .declaration_bindings
                .get(&declaration.declaration)
                .or_else(|| self.declaration_bindings.get(binding))
                .and_then(|entry| self.entries.get(entry))
                .ok_or_else(|| {
                    RuntimeError::module_validation("native declaration is not installed")
                })?;
            if !entry
                .declarations
                .iter()
                .any(|expected| matching::installed(expected, declaration, module))
            {
                return Err(RuntimeError::module_validation(
                    "native declaration differs from its installed contract",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn install(&mut self, registration: Arc<BindingRegistration>) -> NativeResult<()> {
        let invalid = || RuntimeError::metadata_conflict("invalid or duplicate native binding");
        if registration.declarations.is_empty() || registration.declarations.len() > 4096 {
            return Err(invalid());
        }
        let declarations = &registration.declarations;
        for declaration in declarations {
            validate_native_declarations(
                slice::from_ref(declaration),
                declaration.declaration.module(),
                &CancellationToken::default(),
            )
            .map_err(|_| invalid())?;
        }
        let declaration = declarations.first().ok_or_else(invalid)?;
        let CallableImplementation::Native(binding) = &declaration.function.implementation else {
            return Err(invalid());
        };
        let id = binding.clone();
        if self.entries.contains_key(&id)
            || FoundationNative::for_id(&id).is_some()
            || declarations
                .iter()
                .any(|declaration| FoundationNative::for_id(&declaration.declaration).is_some())
        {
            return Err(invalid());
        }
        let mut seen = HashSet::new();
        for declaration in declarations {
            if declaration.function.implementation != CallableImplementation::Native(id.clone())
                || !seen.insert(&declaration.declaration)
                || self
                    .declaration_bindings
                    .contains_key(&declaration.declaration)
            {
                return Err(invalid());
            }
            if matches!(registration.binding.entry, BindingEntry::PathOperation)
                != declaration.path_operation.is_some()
            {
                return Err(RuntimeError::metadata_conflict(
                    "native path operation requires a bound path service",
                ));
            }
            registration.binding.check_policies(&declaration.function)?;
            registration.binding.check(&Signature {
                params: declaration
                    .function
                    .signature
                    .params
                    .iter()
                    .map(|p| p.ty.clone())
                    .collect(),
                result: declaration
                    .concrete_result
                    .clone()
                    .unwrap_or_else(|| declaration.function.signature.return_type.clone()),
            })?;
        }
        let mut catalog = self.catalog.clone();
        for declaration in declarations {
            catalog.insert_declaration(declaration.clone())?;
        }
        for declaration in declarations {
            self.declaration_bindings
                .insert(declaration.declaration.clone(), id.clone());
        }
        self.entries.insert(id, registration);
        self.catalog = catalog;
        Ok(())
    }

    pub(crate) fn link(
        &self,
        import: &NativeImport,
        importer: &BytecodeModule,
        program: &VerifiedProgram,
        validated: &mut DependencyValidation,
        paths: &AdmittedPaths<'_>,
    ) -> NativeResult<Arc<LinkedNativeFunction>> {
        if !FoundationNative::import_allowed(import, &importer.identity) {
            return Err(RuntimeError::module_validation(
                "private foundation native import",
            ));
        }
        let provider = if import.instance.declaration.module() == &importer.identity {
            Some(importer)
        } else {
            dependencies::reachable_owner(importer, import.instance.declaration.module(), program)
        }
        .ok_or_else(|| RuntimeError::module_validation("native provider is not a dependency"))?;
        let declaration = provider
            .native_declarations
            .iter()
            .find(|declaration| declaration.declaration == import.instance.declaration)
            .ok_or_else(|| RuntimeError::module_validation("native declaration is absent"))?;
        let mismatch = || {
            RuntimeError::module_validation("native binding differs from its registered contract")
        };
        if !import.structurally_valid()
            || declaration.function.implementation
                != CallableImplementation::Native(import.binding.clone())
        {
            return Err(mismatch());
        }
        let binding = if let Some(entry) = FoundationNative::for_id(&declaration.declaration) {
            if !entry.declaration_matches(declaration) {
                return Err(mismatch());
            }
            foundation::binding(entry)
        } else {
            let entry = self
                .declaration_bindings
                .get(&import.instance.declaration)
                .or_else(|| self.declaration_bindings.get(&import.binding))
                .and_then(|binding| self.entries.get(binding))
                .ok_or_else(|| {
                    RuntimeError::module_validation("native binding is not installed")
                })?;
            let checked_source = self.source_validation.as_ref().is_some_and(|catalog| {
                entry
                    .declarations
                    .iter()
                    .any(|decl| catalog.declarations.get(&decl.declaration).is_some())
            });
            validated.validate(&entry.required_catalog, program, provider, checked_source)?;
            if !entry
                .declarations
                .iter()
                .any(|expected| matching::installed(expected, declaration, provider))
            {
                return Err(mismatch());
            }
            entry.binding.clone()
        };
        let mut signature = import.signature.clone();
        if let Some(adapter) = &import.result_adapter {
            signature.result = adapter.receiver.clone();
        }
        binding.check(&signature)?;
        let selected = import
            .callables
            .iter()
            .map(|operation| {
                let OperationWitness::Selected(callable) = operation else {
                    return Ok(LinkedOperation::Forward(operation.requirement().clone()));
                };
                let (slot, owner) = program
                    .modules()
                    .iter()
                    .enumerate()
                    .find(|(_, owner)| &owner.identity == callable.instance.declaration.module())
                    .ok_or_else(|| RuntimeError::module_validation("native callable owner"))?;
                let target = match &callable.implementation {
                    CallableImplementation::Script => owner
                        .functions
                        .iter()
                        .find(|function| function.identity.as_ref() == Some(&callable.instance))
                        .map(|function| CallableTarget::Script(function.id)),
                    CallableImplementation::Native(binding) => owner
                        .native_imports
                        .iter()
                        .position(|import| {
                            import.instance == callable.instance
                                && import.binding == *binding
                                && import.signature == callable.signature
                        })
                        .map(|slot| CallableTarget::Native(NativeImportId::new(slot))),
                    CallableImplementation::Required => None,
                }
                .ok_or_else(|| RuntimeError::module_validation("native callable target"))?;
                Ok(LinkedOperation::Ready(LinkedCallable {
                    environment: None,
                    scoped_signature: OnceLock::new(),
                    owner: CallableOwner::Program(ModuleRef::new(slot)),
                    target,
                    params: callable.signature.params.clone().into_boxed_slice(),
                    result: callable.signature.result.clone(),
                    primitive: callable_primitive(callable),
                }))
            })
            .collect::<NativeResult<Vec<_>>>()?;
        Ok(Arc::new(LinkedNativeFunction {
            declaration: import.instance.declaration.clone(),
            path_operation: declaration
                .path_operation
                .as_ref()
                .map(|op| LinkedPathOperation::link(op, paths.for_operation(&op.path)?))
                .transpose()?,
            binding,
            signature,
            result_adapter: LinkedResultAdapter::link(import, program)?,
            prepared_signature: Default::default(),
            selected: selected.into_boxed_slice(),
        }))
    }
}

pub(crate) fn callable_primitive(callable: &NativeCallableApplication) -> Option<RuntimePrimitive> {
    if callable.origin == NativeCallableOrigin::ProtocolAdapter
        && callable
            .signature
            .params
            .iter()
            .all(|ty| matches!((ty).kind(), TyKind::Builtin(_)))
    {
        let member = &callable.requirement.member;
        [
            (Protocol::PartialEq, "eq", RuntimePrimitive::ValueEq),
            (Protocol::Hash, "hash", RuntimePrimitive::ValueHash),
            (Protocol::Ord, "cmp", RuntimePrimitive::ValueCmp),
        ]
        .into_iter()
        .find(|(protocol, name, _)| {
            member
                .parent()
                .is_some_and(|parent| Protocol::from_definition(parent) == Some(*protocol))
                && member.kind() == Some(DefinitionKind::Method)
                && member.occurrence() == Some(0)
                && member.name() == Some(*name)
        })
        .map(|(_, _, primitive)| primitive)
    } else {
        None
    }
}
