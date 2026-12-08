//! Explicit Kagari declarations plus checked local Rust bindings.
pub mod default_lowering;
pub mod enum_builder;
mod host_fields;
pub mod implementation;
pub mod inherent;
mod references;
pub mod trait_builder;
pub mod type_builder;
use crate::{
    error::RuntimeError,
    host::fields::HostFieldBinding,
    native::{
        adapter::NativeAdapter,
        binding::{NativeBinding, NativeResult},
        builder::{
            enum_builder::EnumBuilder, implementation::ImplementationBuilder,
            trait_builder::TraitBuilder, type_builder::TypeBuilder,
        },
        catalog::DeclarationCatalog,
        declarations::{FunctionBuilder, FunctionDecl, normalize_bounds},
        module::NativeModule,
        storage::NativeStorage,
        types::{FunctionRef, Receiver},
    },
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
#[cfg(any(test, feature = "legacy-test-support"))]
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::declarations::{
    callable::CallableImplementation, host::HostFieldRef, module::ModuleDecl,
};
use kagari_types::callable::Signature;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub struct ModuleBuilder {
    pub(crate) declaration: ModuleDecl,
    pub(crate) providers: DeclarationCatalog,
    pub(crate) bindings: BTreeMap<DefinitionId, NativeBinding>,
    pub(crate) storage: BTreeMap<DefinitionId, NativeStorage>,
    host_field_bindings: BTreeMap<HostFieldRef, HostFieldBinding>,
    required_source_traits: BTreeSet<DefinitionId>,
    function_parameters: BTreeMap<DefinitionId, Vec<String>>,
}

impl ModuleBuilder {
    /// Use exact declaration records and binding keys. Full validation runs at finish.
    #[cfg(any(test, feature = "legacy-test-support"))]
    #[doc(hidden)]
    pub fn from_declaration(
        declaration: ModuleDecl,
        providers: &DeclarationCatalog,
        bindings: BTreeMap<DefinitionId, NativeBinding>,
    ) -> NativeResult<Self> {
        let providers = providers.clone();
        declaration
            .declared_definitions(&CancellationToken::default())
            .map_err(conflict)?;
        Ok(Self {
            declaration,
            providers,
            required_source_traits: BTreeSet::new(),
            bindings,
            storage: BTreeMap::new(),
            host_field_bindings: BTreeMap::new(),
            function_parameters: BTreeMap::new(),
        })
    }

    #[cfg(any(test, feature = "legacy-test-support"))]
    #[doc(hidden)]
    pub fn new(identity: &str, providers: &DeclarationCatalog) -> NativeResult<Self> {
        let mut path = identity.split("::");
        let identity =
            ModuleIdentity::new(path.next().unwrap_or_default(), path).map_err(conflict)?;
        let providers = providers.clone();
        let declaration = ModuleDecl::new(identity);
        declaration
            .declared_definitions(&CancellationToken::default())
            .map_err(conflict)?;
        Ok(Self {
            declaration,
            providers,
            required_source_traits: BTreeSet::new(),
            bindings: BTreeMap::new(),
            storage: BTreeMap::new(),
            host_field_bindings: BTreeMap::new(),
            function_parameters: BTreeMap::new(),
        })
    }

    pub(crate) fn definition(
        &self,
        kind: DefinitionKind,
        name: &str,
    ) -> NativeResult<DefinitionId> {
        self.declaration.definition(kind, name).map_err(conflict)
    }

    pub(crate) fn next_implementation_id(&self) -> NativeResult<DefinitionId> {
        self.declaration
            .implementation_id(self.declaration.implementations.len())
            .map_err(conflict)
    }

    /// Set the complete Markdown overview emitted as module documentation.
    pub fn documentation(&mut self, text: impl Into<String>) {
        self.declaration.module_documentation = text.into();
    }

    /// Provider declarations plus local types/traits that have finished validation.
    /// Use this catalog when preparing an explicit typed binding.
    pub fn declarations(&self) -> &DeclarationCatalog {
        &self.providers
    }

    pub fn with_modules(mut self, modules: &[&NativeModule]) -> NativeResult<Self> {
        self.providers
            .merge(&DeclarationCatalog::from_modules(modules)?)?;
        Ok(self)
    }

    /// Find an already declared local function for binding in this builder's scope.
    /// Returns an error if the declaration contains no function with this name.
    pub fn declared_function(&self, name: &str) -> NativeResult<FunctionRef> {
        if !self
            .declaration
            .functions
            .iter()
            .any(|function| function.signature.name == name)
        {
            return Err(RuntimeError::metadata_conflict(
                "unknown function declaration",
            ));
        }
        Ok(FunctionRef {
            id: self.definition(DefinitionKind::Function, name)?,
        })
    }

    /// Select a member from an already authored local implementation for `bind`.
    /// The index is its position in the adopted ModuleDecl's implementation list;
    /// the member retains that impl's identity even when another impl uses its name.
    pub fn declared_method(&self, implementation: usize, name: &str) -> NativeResult<FunctionRef> {
        let Some(group) = self.declaration.implementations.get(implementation) else {
            return Err(conflict("unknown implementation declaration"));
        };
        if !group
            .methods
            .iter()
            .any(|method| method.signature.name == name)
        {
            return Err(conflict("unknown method declaration"));
        }

        let owner = self
            .declaration
            .implementation_id(implementation)
            .map_err(conflict)?;
        Ok(FunctionRef {
            id: ModuleDecl::method_id(&owner, name).map_err(conflict)?,
        })
    }

    pub fn define_function(&mut self, mut declaration: FunctionDecl) -> NativeResult<FunctionRef> {
        if self
            .declaration
            .functions
            .iter()
            .any(|function| function.signature.name == declaration.name)
        {
            return Err(RuntimeError::metadata_conflict(
                "duplicate function declaration",
            ));
        }
        let id = self.definition(DefinitionKind::Function, &declaration.name)?;
        if let Some(documentation) = declaration.documentation.take() {
            self.declaration
                .documentation
                .insert(id.clone(), documentation);
        }
        let function = declaration.lower(CallableImplementation::Native(id.clone()))?;
        self.declaration.functions.push(function);
        Ok(FunctionRef { id })
    }

    pub fn function<T>(
        &mut self,
        function: &FunctionRef,
        configure: impl FnOnce(&mut FunctionBuilder<'_>) -> NativeResult<T>,
    ) -> NativeResult<T> {
        if function.id.module() != &self.declaration.identity
            || function.id.depth() != 1
            || function.id.kind() != Some(DefinitionKind::Function)
            || function.id.occurrence() != Some(0)
        {
            return Err(conflict(
                "function belongs to another module or declaration kind",
            ));
        }
        let signature = self
            .declaration
            .functions
            .iter_mut()
            .find(|signature| Some(signature.signature.name.as_str()) == function.id.name())
            .ok_or_else(|| RuntimeError::metadata_conflict("unknown function declaration"))?;
        let result = configure(&mut FunctionBuilder {
            id: function.id.clone(),

            concrete_results: &mut self.declaration.concrete_results,
            signature,
            requirements: self
                .declaration
                .callable_requirements
                .entry(function.id.clone())
                .or_default(),
            names: self
                .function_parameters
                .entry(function.id.clone())
                .or_default(),
        })?;
        normalize_bounds(signature)?;
        Ok(result)
    }

    /// Bind a raw/primitive, flat call-context or typed owned callback to the
    /// same authored declaration. All forms share signature and duplicate checks.
    pub fn bind<M, R>(
        &mut self,
        function: FunctionRef,
        entry: impl NativeAdapter<M, R>,
    ) -> NativeResult<()> {
        let declaration = self
            .declaration
            .native_declarations()
            .map_err(conflict)?
            .into_iter()
            .find(|declaration| declaration.declaration == function.id)
            .ok_or_else(|| {
                RuntimeError::metadata_conflict("unknown native function declaration")
            })?;
        let binding = entry.prepare(&declaration.function, &self.providers)?;
        binding.check_policies(&declaration.function)?;
        let signature = Signature {
            params: declaration
                .function
                .signature
                .params
                .iter()
                .map(|parameter| parameter.ty.clone())
                .collect(),
            result: declaration
                .concrete_result
                .clone()
                .unwrap_or_else(|| declaration.function.signature.return_type.clone()),
        };
        binding.check(&signature)?;
        if self.bindings.contains_key(&function.id) {
            return Err(RuntimeError::metadata_conflict(
                "duplicate native function binding",
            ));
        }
        self.bindings.insert(function.id, binding);
        Ok(())
    }

    pub fn finish(self) -> NativeResult<NativeModule> {
        NativeModule::checked(
            self.declaration,
            self.bindings.into_iter().collect(),
            self.storage,
            self.host_field_bindings.into_iter().collect(),
            self.required_source_traits,
            &self.providers,
        )
    }

    pub fn define_trait(&mut self, name: impl Into<String>) -> NativeResult<TraitBuilder<'_>> {
        TraitBuilder::new(self, name.into())
    }

    pub fn define_type(&mut self, name: impl Into<String>) -> NativeResult<TypeBuilder<'_>> {
        Ok(TypeBuilder::new(self, name.into()))
    }

    /// Declare an ordinary managed enum; no opaque Rust storage is required.
    pub fn define_enum(&mut self, name: impl Into<String>) -> NativeResult<EnumBuilder<'_>> {
        EnumBuilder::new(self, name.into())
    }

    pub fn implement<T>(
        &mut self,
        receiver: impl Into<Receiver>,
        configure: impl FnOnce(&mut ImplementationBuilder<'_>) -> NativeResult<T>,
    ) -> NativeResult<T> {
        let mut builder = ImplementationBuilder::new(self, receiver.into())?;
        configure(&mut builder)
    }
}

fn conflict(error: impl ToString) -> RuntimeError {
    RuntimeError::metadata_conflict(error.to_string())
}
