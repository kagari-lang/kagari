//! Adapter inventory and verified image installation for bundled providers.

mod core;
mod image;
pub mod installation;
mod numeric;
mod string;

#[cfg(test)]
mod task_tests;

use std::{error::Error, sync::Arc};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_core_image::{self as core_image, PAIR as CORE_PAIR};
use kagari_exec::{
    declarations::{NativeDeclaration, TypeDeclaration, host::HostCallPolicy},
    ids::FunctionRef,
    jit::{CallTarget, JitBody, JitInstruction},
    numeric_exec::{
        method::{NumericMethod, UnaryMath},
        payload::operation::FloatType,
    },
};
use kagari_types::{declaration::FnSignatureCore, language::operation::NativeCallableRequirement};

use crate::{
    api::{engine::Engine, value::TaskScopeRoot},
    code::Bindings,
    native::{
        binding::{
            IntoOperation, NativeBindings, NativeFault, NativeFn, Operation,
            storage::NativeStorageFault, typed,
        },
        managed::NativeTarget,
        provider::{IntoCallback, Plain, ProviderIndex},
    },
    vm::{RuntimeLimits, driver::DriveStatus, native::NativeCtx},
};
use crate::{error::RuntimeError, host::HostError};

use self::{
    core::modules,
    image::{check_cancel, conflict},
    installation::compact,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    Function(String),
    Method { header: String, method: String },
}

pub type Requirements =
    Box<dyn FnOnce(&FnSignatureCore) -> NativeResult<Vec<NativeCallableRequirement>>>;

/// Result of preparing a bundled Native provider.
pub type NativeResult<T> = Result<T, RuntimeError>;

/// One module's Native implementations and storage requirements.
/// Registration records selectors only. Sealing checks the exact declarations
/// and linking checks the concrete applications before any call can execute.
#[derive(Default)]
pub struct NativeModule {
    /// Authored selectors in registration order.
    pub bindings: Vec<Binding>,
    /// Storage declarations belonging to this same module.
    pub storage: Vec<StorageBinding>,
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

    /// Register a closed function with inferred scalar carriers or a typed adapter.
    pub fn function<A>(&mut self, name: &str, operation: impl ModuleOperation<A>) {
        self.bind(Binding::function(name, operation));
    }

    /// Prepare a capturing callback using only self-contained value codecs.
    /// No installed Host handle, user schema or receiver is available here.
    pub fn callback<A>(
        &mut self,
        name: &str,
        callback: impl IntoCallback<Plain, A>,
    ) -> NativeResult<()> {
        let binding = callback.prepare(&ProviderIndex::default()).ok_or_else(|| {
            RuntimeError::module_validation(format!(
                "bundled callback {name} requires self-contained codecs"
            ))
        })?;
        self.function(name, binding.operation);
        Ok(())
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

impl<A, F: IntoOperation<A>> ModuleOperation<A> for F {
    fn into_binding(self) -> CompactBinding {
        CompactBinding(Installer::Ordinary(self.into_operation()))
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
        configure: impl FnOnce(&FnSignatureCore) -> NativeResult<Vec<NativeCallableRequirement>>
        + 'static,
    ) -> Self {
        self.requirements = Some(Box::new(configure));
        self
    }
}

/// Collect each authored Core module with its operation and storage registrations.
#[doc(hidden)]
pub fn core_modules() -> impl Iterator<Item = (ModuleIdentity, NativeModule)> {
    modules()
}

type TextSink = dyn Fn(&str) -> Result<(), HostError> + Send + Sync;

enum Installer {
    Ordinary(Operation),
    HostText(Arc<TextSink>),
    Task,
}

/// The cold installation half of a bundled adapter. The callback is not run
/// until an independently verified application has linked to its full contract.
pub struct CompactBinding(Installer);

impl CompactBinding {
    /// Bind one closed, width-matched function without admitting arbitrary callbacks.
    pub fn unary_math(width: FloatType, op: UnaryMath) -> Self {
        Operation::numeric(NumericMethod::Math(width, op)).into_binding()
    }

    pub fn host_text(sink: impl Fn(&str) -> Result<(), HostError> + Send + Sync + 'static) -> Self {
        Self(Installer::HostText(Arc::new(sink)))
    }

    pub(crate) fn string_default() -> Self {
        typed::<StringDefault>().into_binding()
    }

    pub(crate) fn task() -> Self {
        Self(Installer::Task)
    }
}

/// Sealed selection of the Alloc buffer declaration. Its elements live in
/// typed GC arrays; the provider image supplies no Rust payload layout.
pub struct StorageBinding {
    declaration: DefinitionId,
}

impl StorageBinding {
    pub(crate) fn buffer() -> Self {
        Self {
            declaration: NativeTarget::new("kagari-alloc", &["buffer"], "Buffer").declaration(),
        }
    }

    /// Definition ID that must be present in the selected provider image.
    pub fn declaration(&self) -> &DefinitionId {
        &self.declaration
    }

    pub(crate) fn install(
        self,
        bindings: &mut NativeBindings,
        declaration: &TypeDeclaration,
    ) -> Result<(), NativeStorageFault> {
        if self.declaration != declaration.declaration {
            return Err(NativeStorageFault::Mismatch);
        }
        bindings.bind_buffer(declaration)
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

    /// Lower eligible calls in a verified body for a bundled Core deployment.
    /// A true result requires a Core-dependent export and link-time admission.
    /// The projection must be from this exact program and function.
    pub fn specialize_core_body(
        &self,
        program: &VerifiedCompactProgram,
        function: FunctionRef,
        body: &mut JitBody,
        cancel: &CancellationToken,
    ) -> Result<bool, RuntimeError> {
        if self.0.official_core.is_none() {
            return Ok(false);
        }
        let owner = program.owner_module(function).expect("verified body owner");
        let imports = &program.program().modules[owner.index()].native_imports;
        let mut changed = false;
        for block in &mut body.blocks {
            check_cancel(cancel)?;
            for op in &mut block.instructions {
                check_cancel(cancel)?;
                if let JitInstruction::Call(site) = *op
                    && let CallTarget::Native(index) = site.target
                    && let Some(kind) = self.0.offline_op(
                        &imports[index as usize],
                        program.storage_layouts(),
                        site.result,
                    )
                {
                    *op = JitInstruction::Primitive {
                        pc: site.pc as usize,
                        kind,
                        args: site.args,
                    };
                    changed = true;
                }
            }
        }
        Ok(changed)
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
            Installer::Ordinary(operation) => self.0.bind_operation(declaration, operation),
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
        binding.install(&mut self.0, declaration).map_err(|error| {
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
                .runtime(RuntimeLimits::default())
                .call_with_cancel(function, (), cancel)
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
        let mut actor = program.runtime(RuntimeLimits::default());
        let scope = actor.task_scope();
        let handle = scope.handle(&mut actor)?;
        let task = actor.submit_with_cancel(function, (&handle,), cancel)?;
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
