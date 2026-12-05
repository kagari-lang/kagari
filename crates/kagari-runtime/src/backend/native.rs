//! Installation and invocation of trusted compiler products without a compiler dependency.
use crate::{
    Runtime,
    backend::BackendInvocationError,
    error::{RuntimeError, fault::EngineFault, reason::CancellationReason, trap::TrapReason},
    error_trace::ErrorTrace,
    jit_abi::{NATIVE_HELPERS, scalars::decode_native_value},
    module::{
        ExecutableModule, ModuleEpochRetention,
        dispatch::CallRoute,
        managed::source::RevisionSource,
        retention::{ProgramLease, RetentionOrigin},
    },
    native::conversion::arguments::ArgumentValues,
    resource::native_stack::NativeStackMark,
    value::carriers::RootedValue,
};
use kagari_types::{arithmetic::ArithmeticError, scalar::error::ScalarError};
use std::{mem, sync::Arc};

use {
    kagari_exec::abi::{
        native::ExecutableEntryPoint,
        native_call::{
            JIT_STATUS_CANCELLED, JIT_STATUS_ENGINE_FAULT, JIT_STATUS_INTEGER_OVERFLOW,
            JIT_STATUS_INVALID_HEAP_REFERENCE, JIT_STATUS_INVALID_RUNTIME, JIT_STATUS_OK,
            JIT_STATUS_RESOURCE_LIMIT, JitCompiledFunction, JitValue, NativeInvocationContext,
        },
        representation::ValueType,
        version::{KAGARI_RUNTIME_ABI_VERSION, KAGARI_RUNTIME_HELPER_ABI_VERSION},
    },
    kagari_exec::native::{ExecutableFunctionArtifact, NativeCompilationProduct},
};

use kagari_bytecode::module::CallableTarget;

/// Native code bound to one runtime and one exact executable publication.
/// Cloning retains code memory and module instances; its descriptor is immutable.
/// An ordinary invocation rejects the product if its route now selects other code.
#[derive(Debug, Clone)]
pub struct InstalledNativeFunction {
    product: Arc<NativeCompilationProduct>,
    module: ExecutableModule,
    route: CallRoute,
    _retention: ProgramLease,
}

impl InstalledNativeFunction {
    pub fn artifact(&self) -> &ExecutableFunctionArtifact {
        &self.product.artifact
    }

    pub fn module(&self) -> &ExecutableModule {
        &self.module
    }
}

/// Captured before the native frame unwinds, preserving its failure origin.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{error}")]
pub struct NativeInvocationFailure {
    #[source]
    pub error: BackendInvocationError,
    pub trace: Arc<ErrorTrace>,
}

struct NativeStackInvocation<'runtime> {
    runtime: &'runtime mut Runtime,
    mark: Option<NativeStackMark>,
}

impl Drop for NativeStackInvocation<'_> {
    fn drop(&mut self) {
        if let Some(mark) = self.mark.take() {
            self.runtime.resources.leave_native_stack(mark);
        }
    }
}

impl Runtime {
    /// Bind executable memory to this runtime's verified module and dependency closure.
    /// Installation does not invoke code. Unsupported signatures fail before entry.
    ///
    /// # Safety
    /// The product must be generated for this exact verified module and pinned program,
    /// this host target, and the current Kagari native/helper ABI. Its entry must obey
    /// `JitCompiledFunction`, including polling points, roots and helper contracts.
    /// The owner must retain all referenced executable pages and links while any clone
    /// of the product exists. Native code must not unwind through the C ABI.
    /// Descriptor validation cannot establish these properties for arbitrary pointers.
    pub unsafe fn install_native_function(
        &mut self,
        module: &ExecutableModule,
        product: Arc<NativeCompilationProduct>,
        origin: RetentionOrigin<'_>,
    ) -> Result<InstalledNativeFunction, BackendInvocationError> {
        self.validate_executable_module(module)
            .map_err(runtime_failure)?;
        self.resources()
            .ensure_execution_allowed()
            .map_err(runtime_failure)?;
        validate_product(module, &product.artifact)?;
        let retention = self
            .retain_program(
                module,
                ModuleEpochRetention::CompiledArtifact,
                origin.resolve(self, module).map_err(runtime_failure)?,
            )
            .ok_or_else(|| {
                runtime_failure(RuntimeError::module_validation(
                    "native dependency was released",
                ))
            })?;
        let route = module
            .bind_call_route(CallableTarget::Script(product.artifact.function))
            .map_err(runtime_failure)?;
        Ok(InstalledNativeFunction {
            route,
            product,
            module: module.clone(),
            _retention: retention,
        })
    }

    /// Invoke installed code only when it matches the current checked call target.
    /// A stale product is rejected before entry, not treated as a fallback request.
    /// Failures after native entry never request an interpreter restart.
    pub fn invoke_native_function(
        &mut self,
        installed: &InstalledNativeFunction,
    ) -> Result<RootedValue, NativeInvocationFailure> {
        let failure = |runtime: &Runtime, error| NativeInvocationFailure {
            error,
            trace: runtime.capture_error_trace(),
        };
        self.with_revision_origin(
            &installed.module,
            RevisionSource::Host(installed._retention.revision()),
            |_, _| Ok(()),
        )
        .map_err(runtime_failure)
        .map_err(|error| failure(self, error))?;
        self.resources()
            .ensure_execution_allowed()
            .map_err(runtime_failure)
            .map_err(|error| failure(self, error))?;
        let selected = self
            .select_call_route(&installed.route)
            .map_err(runtime_failure)
            .map_err(|error| failure(self, error))?;
        if selected.owner().key() != installed.module.key()
            || selected.owner().program_fingerprint() != installed.module.program_fingerprint()
            || selected.target() != CallableTarget::Script(installed.artifact().function)
        {
            return Err(failure(
                self,
                runtime_failure(RuntimeError::module_validation(
                    "installed native product does not match the current call target",
                )),
            ));
        }
        // The existing native subset has no observer callbacks. Metadata alone
        // does not grant permission to bypass an attached execution observer.
        if self
            .resources()
            .active_session()
            .is_some_and(|session| session.observer_attached.get())
        {
            return Err(failure(
                self,
                BackendInvocationError::UnsupportedArtifact(
                    "native invocation with an execution observer is unsupported".into(),
                ),
            ));
        }
        let mut stack = self
            .enter_execution_stack(&installed.module)
            .map_err(|error| {
                let trace = error.trace().cloned().unwrap_or_default();
                NativeInvocationFailure {
                    error: runtime_failure(error),
                    trace,
                }
            })?;
        stack
            .with(|runtime, frames| {
                frames
                    .push_callable(
                        runtime,
                        selected.owner().clone(),
                        selected.target(),
                        ArgumentValues::scalars(&[]),
                        None,
                    )
                    .map_err(|error| error.with_trace(runtime.capture_error_trace()))?;
                Ok(runtime
                    .call_native_entry(installed)
                    .map_err(|error| failure(runtime, error)))
            })
            .map_err(|error| {
                let trace = error.trace().cloned().unwrap_or_default();
                NativeInvocationFailure {
                    error: runtime_failure(error),
                    trace,
                }
            })?
    }

    fn call_native_entry(
        &mut self,
        installed: &InstalledNativeFunction,
    ) -> Result<RootedValue, BackendInvocationError> {
        let ExecutableEntryPoint::Native { address, .. } = installed.artifact().code.entry else {
            unreachable!("installation validates the entry")
        };
        // SAFETY: installation establishes code lifetime and ABI; the sealed handle
        // retains the product and versions, and the active frame supplies context.
        let function = unsafe { mem::transmute::<usize, JitCompiledFunction>(address) };
        let mark = self
            .resources
            .enter_native_stack()
            .map_err(runtime_failure)?;
        let invocation = NativeStackInvocation {
            runtime: self,
            mark: Some(mark),
        };
        let runtime = &mut *invocation.runtime;
        let mut result = JitValue::default();
        let context = NativeInvocationContext {
            runtime: (runtime as *mut Self).cast_const().cast(),
            helpers: &NATIVE_HELPERS,
        };
        let status = unsafe { function(&context, &mut result) };
        runtime
            .resources()
            .ensure_execution_allowed()
            .map_err(runtime_failure)?;
        check_status(runtime, status)?;
        let (representation, value) = decode_native_value(result).ok_or_else(|| {
            runtime_failure(
                runtime
                    .resources()
                    .quarantine(EngineFault::CompiledFunctionReturnedAnInvalidValue),
            )
        })?;
        let expected = installed.module.bytecode.functions[installed.artifact().function.index()]
            .metadata
            .return_type;
        if representation != expected {
            return Err(runtime_failure(runtime.resources().quarantine(
                EngineFault::CompiledFunctionReturnedTheWrongRepresentation,
            )));
        }
        Ok(value)
    }
}

fn runtime_failure(error: RuntimeError) -> BackendInvocationError {
    BackendInvocationError::RuntimeFailure(error)
}

fn validate_product(
    module: &ExecutableModule,
    artifact: &ExecutableFunctionArtifact,
) -> Result<(), BackendInvocationError> {
    let unsupported = |reason: &str| BackendInvocationError::UnsupportedArtifact(reason.into());
    if artifact.code.runtime_abi_version != KAGARI_RUNTIME_ABI_VERSION
        || artifact.code.runtime_helper_abi_version != KAGARI_RUNTIME_HELPER_ABI_VERSION
    {
        return Err(unsupported(
            "native product ABI version differs from this runtime",
        ));
    }
    let function = module
        .bytecode
        .functions
        .get(artifact.function.index())
        .filter(|function| function.id == artifact.function)
        .ok_or_else(|| unsupported("native function is absent from the verified module"))?;
    if function.metadata.effects.may_suspend {
        return Err(unsupported(
            "native suspension is not supported; use the owned interpreter driver",
        ));
    }
    if !matches!(artifact.code.entry, ExecutableEntryPoint::Native { address, .. } if address != 0)
    {
        return Err(unsupported("native product has no resolved entry"));
    }
    if usize::from(artifact.code.target.pointer_width) != usize::BITS as usize {
        return Err(unsupported(
            "native target pointer width differs from this host",
        ));
    }
    if function.parameter_count != 0
        || !matches!(
            function.metadata.return_type,
            ValueType::Unit | ValueType::Bool | ValueType::I32
        )
    {
        return Err(unsupported(
            "native entry requires a zero-argument scalar signature",
        ));
    }
    if artifact
        .safepoints
        .iter()
        .any(|point| point.instruction_offset >= function.metadata.origins.len())
        || artifact
            .code
            .traps
            .iter()
            .any(|trap| trap.instruction_offset >= function.metadata.origins.len())
    {
        return Err(unsupported(
            "native point offset is outside the verified function",
        ));
    }
    Ok(())
}

fn check_status(runtime: &Runtime, status: i32) -> Result<(), BackendInvocationError> {
    let error = match status {
        JIT_STATUS_OK => return Ok(()),
        JIT_STATUS_RESOURCE_LIMIT => runtime
            .resources()
            .termination()
            .unwrap_or_else(|| RuntimeError::resource_limit("instruction steps")),
        JIT_STATUS_CANCELLED => RuntimeError::from(CancellationReason::ExecutionCancelled),
        JIT_STATUS_INTEGER_OVERFLOW => {
            RuntimeError::from(ScalarError::from(ArithmeticError::Overflow))
        }
        JIT_STATUS_INVALID_HEAP_REFERENCE => {
            RuntimeError::from(TrapReason::InvalidHeapReferenceAtSafepoint)
        }
        JIT_STATUS_ENGINE_FAULT | JIT_STATUS_INVALID_RUNTIME => runtime
            .resources()
            .quarantine(EngineFault::NativeExecutionReportedAnEngineFault),
        _ => runtime
            .resources()
            .quarantine(EngineFault::CompiledFunctionReturnedAnUnknownStatus),
    };
    Err(runtime_failure(error))
}
