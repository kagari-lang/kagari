//! Adapter inventory and verified image installation for bundled providers.

mod core;
mod image;
pub mod installation;
mod numeric;
mod string;

#[cfg(test)]
mod task_tests;

use std::{collections::BTreeMap, error::Error, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_core_image::{self as core_image, PAIR as CORE_PAIR};
use kagari_exec::declarations::{NativeDeclaration, TypeDeclaration, host::HostCallPolicy};
use kagari_types::{
    declaration::{FnSignatureCore, TraitDef},
    language::{Protocol, operation::NativeCallableRequirement},
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::{
    api::{engine::Engine, value::TaskScopeRoot},
    code::Bindings,
    native::{
        array::ArrayOperation,
        binding::{
            BoundAdapter, NativeBindings, NativeFault, NativeFn, NativeLinkFault,
            scalar::ScalarOperation,
            storage::{GenericLane, NativeStorageFault},
        },
        generic::{GenericAdapter, GenericNativeFn},
        managed::NativeTarget,
        payload::NativeData,
        reduction::Reduction,
        task::valid_task_storage,
    },
    vm::{Limits, driver::DriveStatus, native::NativeCtx},
};
use crate::{error::RuntimeError, host::HostError};

use self::{
    core::{bindings as core_adapters, identity::trait_id},
    image::{check_cancel, conflict},
    installation::compact,
    string::builder,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    Function(String),
    Method { header: String, method: String },
}

pub type Requirements = Box<
    dyn FnOnce(
        &FnSignatureCore,
        &RequirementCatalog,
    ) -> NativeResult<Vec<NativeCallableRequirement>>,
>;

/// Result of preparing a bundled Native provider.
pub type NativeResult<T> = Result<T, RuntimeError>;

/// One module's Native implementations and storage requirements.
/// Registration records selectors only. Sealing checks the exact declarations
/// and linking checks the concrete applications before any call can execute.
#[derive(Default)]
pub struct NativeModule {
    bindings: Vec<Binding>,
    storage: Vec<StorageBinding>,
}

#[allow(
    private_bounds,
    reason = "only checked Native adapters can be registered"
)]
impl NativeModule {
    /// Start an empty registration for one module.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a function with inferred scalar carriers or an explicit scoped
    /// `GenericAdapter`. Scalar signatures accept up to four arguments and
    /// return a scalar, an optional scalar or a fallible scalar.
    pub fn function<A>(&mut self, name: &str, operation: impl ModuleOperation<A>) {
        self.bind(Binding::function(name, operation));
    }

    /// Register an associated or instance method under its authored impl
    /// header. The receiver of an instance method is the first Rust argument.
    pub fn method<A>(&mut self, header: &str, name: &str, operation: impl ModuleOperation<A>) {
        self.bind(Binding::method(header, name, operation));
    }

    /// Register a binding with explicit carrier or callback requirements.
    pub fn bind(&mut self, binding: Binding) {
        self.bindings.push(binding);
    }

    /// Register the layout of one declared opaque Native type.
    pub fn storage(&mut self, storage: StorageBinding) {
        self.storage.push(storage);
    }

    /// Consume the registration for offline sealing or source-free installation.
    pub fn into_parts(self) -> (Vec<Binding>, Vec<StorageBinding>) {
        (self.bindings, self.storage)
    }
}

impl Extend<Binding> for NativeModule {
    fn extend<I: IntoIterator<Item = Binding>>(&mut self, bindings: I) {
        self.bindings.extend(bindings);
    }
}

pub struct Binding {
    pub target: Target,
    pub requirements: Option<Requirements>,
    pub host_policy: Option<HostCallPolicy>,
    pub compact: CompactBinding,
}

/// Select the checked adapter at registration. The argument tuple distinguishes
/// ordinary Rust functions of different arities without any run-time inspection.
trait ModuleOperation<A> {
    fn into_binding(self) -> CompactBinding;
}

impl<A, F: ScalarOperation<A>> ModuleOperation<A> for F {
    fn into_binding(self) -> CompactBinding {
        CompactBinding(Installer::Bound(self.adapter()))
    }
}

impl ModuleOperation<()> for GenericAdapter {
    fn into_binding(self) -> CompactBinding {
        CompactBinding(Installer::Configured(self))
    }
}

impl ModuleOperation<()> for CompactBinding {
    fn into_binding(self) -> CompactBinding {
        self
    }
}

#[allow(
    private_bounds,
    reason = "only checked Native adapters can be registered"
)]
impl Binding {
    pub fn function<A>(name: impl Into<String>, operation: impl ModuleOperation<A>) -> Self {
        Self::new(Target::Function(name.into()), operation.into_binding())
    }

    pub fn method<A>(
        header: impl Into<String>,
        name: impl Into<String>,
        operation: impl ModuleOperation<A>,
    ) -> Self {
        Self::new(
            Target::Method {
                header: header.into(),
                method: name.into(),
            },
            operation.into_binding(),
        )
    }

    fn new(target: Target, compact: CompactBinding) -> Self {
        Self {
            target,
            requirements: None,
            host_policy: None,
            compact,
        }
    }

    pub fn with_requirements(
        mut self,
        configure: impl FnOnce(
            &FnSignatureCore,
            &RequirementCatalog,
        ) -> NativeResult<Vec<NativeCallableRequirement>>
        + 'static,
    ) -> Self {
        self.requirements = Some(Box::new(configure));
        self
    }
}

/// Describe ordered calls to the canonical PartialEq member selected by the catalog.
pub fn partial_eq_requirements(
    catalog: &RequirementCatalog,
    receivers: Vec<Ty>,
) -> NativeResult<Vec<NativeCallableRequirement>> {
    let equal = catalog.trait_reference(&trait_id("PartialEq"))?;
    let member = equal.method("eq")?;
    let interface = NominalTy {
        declaration: equal.id(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    Ok(receivers
        .into_iter()
        .map(|receiver| NativeCallableRequirement {
            receiver,
            interface: interface.clone(),
            member: member.clone(),
            arguments: vec![],
        })
        .collect())
}

/// Describe a call to the canonical Core `Debug::debug` member.
pub fn debug_requirement(
    catalog: &RequirementCatalog,
    receiver: Ty,
) -> NativeResult<NativeCallableRequirement> {
    let debug = catalog.trait_reference(&Protocol::Debug.definition())?;
    Ok(NativeCallableRequirement {
        receiver,
        interface: NominalTy {
            declaration: debug.id(),
            arguments: vec![],
            associated_types: Default::default(),
        },
        member: debug.method("debug")?,
        arguments: vec![],
    })
}

/// Describe a call to the canonical Core `Hash::hash` member.
pub fn hash_requirement(
    catalog: &RequirementCatalog,
    receiver: Ty,
) -> NativeResult<NativeCallableRequirement> {
    let hash = catalog.trait_reference(&Protocol::Hash.definition())?;
    Ok(NativeCallableRequirement {
        receiver,
        interface: NominalTy {
            declaration: hash.id(),
            arguments: vec![],
            associated_types: Default::default(),
        },
        member: hash.method("hash")?,
        arguments: vec![],
    })
}

/// Adapter selectors for the offline Core image generator. Does not install bindings.
#[doc(hidden)]
pub fn core_bindings() -> impl Iterator<Item = (ModuleIdentity, Vec<Binding>)> {
    core_adapters()
}

/// Exact opaque storage descriptors for the same Core cohort as `core_bindings`.
#[doc(hidden)]
pub fn core_storage() -> impl Iterator<Item = StorageBinding> {
    StorageBinding::string_cursors()
        .into_iter()
        .chain([builder::storage()])
}

/// Checked trait headers from the selected source providers or verified image.
/// The headers resolve callback requirements. They grant no installation authority.
pub struct RequirementCatalog(BTreeMap<DefinitionId, TraitDef>);

impl RequirementCatalog {
    pub fn new(
        traits: impl IntoIterator<Item = (DefinitionId, TraitDef)>,
        cancel: &CancellationToken,
    ) -> NativeResult<Self> {
        let mut records = BTreeMap::new();
        for (id, header) in traits {
            check_cancel(cancel)?;
            if id.kind() != Some(DefinitionKind::Trait)
                || id.name() != Some(header.name.as_str())
                || records.insert(id, header).is_some()
            {
                return Err(conflict("invalid or repeated trait requirement owner"));
            }
        }
        check_cancel(cancel)?;
        Ok(Self(records))
    }

    pub(super) fn trait_reference(&self, id: &DefinitionId) -> NativeResult<TraitReference<'_>> {
        let (id, header) = self
            .0
            .get_key_value(id)
            .ok_or_else(|| conflict("missing bundled trait requirement owner"))?;
        Ok(TraitReference { id, header })
    }
}

pub(super) struct TraitReference<'a> {
    id: &'a DefinitionId,
    header: &'a TraitDef,
}

impl TraitReference<'_> {
    pub(super) fn id(&self) -> DefinitionId {
        self.id.clone()
    }

    pub(super) fn method(&self, name: &str) -> NativeResult<DefinitionId> {
        if !self
            .header
            .methods
            .iter()
            .any(|method| method.signature.name == name)
        {
            return Err(conflict("missing bundled trait requirement method"));
        }
        self.id
            .child(DefinitionKind::Method, name, 0)
            .map_err(conflict)
    }

    pub(super) fn associated_type(&self, name: &str) -> NativeResult<DefinitionId> {
        let member = self
            .id
            .child(DefinitionKind::AssociatedType, name, 0)
            .map_err(conflict)?;
        self.header
            .associated_types
            .iter()
            .find(|candidate| candidate.declaration == member)
            .map(|_| member)
            .ok_or_else(|| RuntimeError::metadata_conflict("missing bundled associated type"))
    }
}

type Install = fn(&mut NativeBindings, NativeDeclaration) -> Result<(), NativeLinkFault>;
type TextSink = dyn Fn(&str) -> Result<(), HostError> + Send + Sync;

enum Installer {
    Exact(Install),
    Configured(GenericAdapter),
    Bound(BoundAdapter),
    HostText(Arc<TextSink>),
    Array(ArrayOperation),
    Reduction(Reduction),
    Task,
}

/// The cold installation half of a bundled adapter. The callback is not run
/// until an independently verified application has linked to its full contract.
pub struct CompactBinding(Installer);

impl CompactBinding {
    /// Prepare an open-generic thunk for a bundled selector. Installation and
    /// linking check it through the same path as a host-registered generic thunk.
    pub fn generic<N: GenericNativeFn>() -> Self {
        Self(Installer::Exact(NativeBindings::bind_generic::<N>))
    }

    pub fn host_text(sink: impl Fn(&str) -> Result<(), HostError> + Send + Sync + 'static) -> Self {
        Self(Installer::HostText(Arc::new(sink)))
    }

    pub(crate) fn array_length() -> Self {
        Self(Installer::Array(ArrayOperation::Length))
    }

    pub(crate) fn array_is_empty() -> Self {
        Self(Installer::Array(ArrayOperation::IsEmpty))
    }

    pub(crate) fn array_index() -> Self {
        Self(Installer::Array(ArrayOperation::Index))
    }

    pub(crate) fn array_equal() -> Self {
        Self(Installer::Array(ArrayOperation::Equal))
    }

    pub(crate) fn reduction(item: BuiltinType, product: bool) -> Self {
        Self(Installer::Reduction(Reduction { item, product }))
    }

    pub(crate) fn string_default() -> Self {
        Self::typed::<StringDefault>()
    }

    pub(crate) fn task() -> Self {
        Self(Installer::Task)
    }

    /// Prepare a typed thunk for a bundled selector using ordinary Native carriers.
    pub fn typed<N: NativeFn>() -> Self {
        Self(Installer::Exact(NativeBindings::bind::<N>))
    }
}

type InstallStorage = fn(
    &mut NativeBindings,
    &TypeDeclaration,
    &'static [GenericLane],
) -> Result<(), NativeStorageFault>;

/// Cold registration of a bundled opaque Native storage declaration. The
/// descriptor selects an owner by exact ID; it does not supply the script contract.
pub struct StorageBinding {
    declaration: DefinitionId,
    lanes: &'static [GenericLane],
    bind: InstallStorage,
}

impl StorageBinding {
    /// Associate a fixed Rust payload and lane schema with an open Native type.
    pub fn generic<T: NativeData>(target: NativeTarget, lanes: &'static [GenericLane]) -> Self {
        Self {
            declaration: target.declaration(),
            lanes,
            bind: NativeBindings::bind_generic_storage::<T>,
        }
    }

    /// Definition ID that must be present in the selected provider image.
    pub fn declaration(&self) -> &DefinitionId {
        &self.declaration
    }
}

struct StringDefault;

impl NativeFn for StringDefault {
    type Args = ();
    type Output = String;

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<String, NativeFault> {
        Ok(String::new())
    }
}

/// Offline provider installation. Application products are only inputs to
/// linking and cannot supply or replace declarations in this installation.
#[derive(Default)]
pub struct CompactProviders(NativeBindings);

impl CompactProviders {
    /// Install the bundled Core and Alloc providers from their verified artifact and map.
    pub fn core(cancel: &CancellationToken) -> Result<Self, RuntimeError> {
        let image = core_image::verified(cancel);
        check_cancel(cancel)?;
        let image = image.map_err(|error| {
            RuntimeError::module_validation(format!("bundled Compact image: {error}"))
        })?;
        compact::install((image, CORE_PAIR.1), None, cancel)
    }

    pub(crate) fn validate_task_storage(
        program: &VerifiedCompactProgram,
    ) -> Result<(), RuntimeError> {
        if !program.program().modules.iter().any(valid_task_storage) {
            return Err(RuntimeError::metadata_conflict(
                "bundled Compact Core has invalid Task storage or SpawnError",
            ));
        }
        Ok(())
    }

    /// Install an exact task method or pair constructor from the trusted Compact Core provider
    /// inventory, never from an application's imports. Legacy factory-based
    /// spawn declarations are deliberately rejected by this adapter.
    pub(crate) fn install_task(
        &mut self,
        declaration: NativeDeclaration,
    ) -> Result<(), RuntimeError> {
        self.0
            .bind_task(declaration)
            .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))
    }

    pub(crate) fn install(
        &mut self,
        declaration: NativeDeclaration,
        binding: CompactBinding,
    ) -> Result<(), RuntimeError> {
        match binding.0 {
            Installer::Configured(adapter) => self.0.bind_configured(declaration, adapter),
            Installer::Exact(bind) => bind(&mut self.0, declaration),
            Installer::Bound(adapter) => self.0.bind_owned(declaration, adapter),
            Installer::Array(operation) => self.0.bind_array(declaration, operation),
            Installer::Reduction(reduction) => self.0.bind_reduction(declaration, reduction),
            Installer::Task => return self.install_task(declaration),
            Installer::HostText(sink) => self
                .0
                .bind_host_text(declaration, move |text, _| sink(text)),
        }
        .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))
    }

    fn install_storage(
        &mut self,
        declaration: &TypeDeclaration,
        binding: StorageBinding,
    ) -> NativeResult<()> {
        (binding.bind)(&mut self.0, declaration, binding.lanes).map_err(|error| {
            conflict(format_args!(
                "invalid Native storage binding for {:?}: {error}",
                declaration.declaration
            ))
        })
    }

    /// Private Compact acceptance entry until the Runtime facade is exported.
    /// All products share the same provider registry and each runs in a fresh actor.
    pub fn run_units(
        self,
        inputs: impl IntoIterator<Item = (VerifiedCompactProgram, &'static str)>,
        cancel: &CancellationToken,
    ) -> Result<(), Box<dyn Error>> {
        let engine = self.into_engine();
        for (product, entry) in inputs {
            let program = engine.link(product, cancel)?;
            let function = program.bind::<(), ()>(entry)?;
            program
                .runtime(Limits::default())
                .call(function, (), cancel)
                .map_err(|error| format!("Compact execution of {entry}: {error:?}"))?;
        }
        Ok(())
    }

    /// Private source-free Task installation probe until the Runtime facade is exported.
    pub fn run_task_scope_i32(
        self,
        product: VerifiedCompactProgram,
        entry: &str,
        cancel: &CancellationToken,
    ) -> Result<i32, Box<dyn Error>> {
        let program = self.into_engine().link(product, cancel)?;
        let function = program.bind_async::<(TaskScopeRoot,), i32>(entry)?;
        let mut actor = program.runtime(Limits::default());
        let scope = actor.task_scope();
        let handle = scope.handle(&mut actor)?;
        let task = actor.submit(function, (&handle,), cancel)?;
        if actor.drive_ready()? != DriveStatus::Idle {
            return Err("bundled Task probe is waiting for external completion".into());
        }
        task.outcome()
            .ok_or("bundled Task probe has no outcome")?
            .result()
            .map_err(|error| format!("Compact execution of {entry}: {error:?}").into())
    }

    /// Seal this provider installation for linking verified products.
    pub fn into_engine(self) -> Engine {
        Engine::new(Bindings {
            native: Some(Arc::new(self.into_native())),
            ..Default::default()
        })
    }

    pub(crate) fn into_native(self) -> NativeBindings {
        self.0
    }
}
