//! Install Compact adapters from independently checked, trusted provider sources.

mod numeric;
mod string;
#[cfg(test)]
mod task_tests;

use std::{error::Error, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::verify::VerifiedCompactProgram;
use kagari_core_image::PAIR as CORE_PAIR;
use kagari_exec::declarations::NativeDeclaration;
use kagari_types::{callable::Signature, scalar::BuiltinType};

use crate::{
    error::RuntimeError,
    host::HostError,
    native::bundled::{collections::Shape, installation::compact},
};

use super::{
    api::{engine::Engine, value::TaskScopeRoot},
    code::Bindings,
    native::{
        array::ArrayOperation,
        binding::{
            BoundThunk, NativeBindings, NativeFault, NativeFn, NativeLinkFault, ResultEncoding,
        },
        collection::CollectionDebug,
        reduction::Reduction,
        task::valid_task_storage,
    },
    vm::{Limits, driver::DriveStatus, native::NativeCtx},
};

type Install = fn(&mut NativeBindings, NativeDeclaration) -> Result<(), NativeLinkFault>;
type TextSink = dyn Fn(&str) -> Result<(), HostError> + Send + Sync;

enum Installer {
    Exact(Install),
    Bound {
        signature: Signature,
        invoke: Arc<BoundThunk>,
        encoding: ResultEncoding,
    },
    HostText(Arc<TextSink>),
    Array(ArrayOperation),
    Collection(Shape),
    CollectionDebug(CollectionDebug),
    Reduction(Reduction),
    Task,
}

/// The cold installation half of a bundled adapter. The callback is not run
/// until an independently verified application has linked to its full contract.
pub struct CompactBinding(Installer);

impl CompactBinding {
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

    pub fn collection_equality(shape: Shape) -> Self {
        Self(Installer::Collection(shape))
    }

    /// The non-executing preview of an exact Std collection interface box.
    pub fn collection_debug(shape: Shape, mutable: bool) -> Self {
        Self(Installer::CollectionDebug(CollectionDebug {
            shape,
            mutable,
        }))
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

    fn typed<N: NativeFn>() -> Self {
        Self(Installer::Exact(NativeBindings::bind::<N>))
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
        compact::install(CORE_PAIR, None, cancel)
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
            Installer::Exact(bind) => bind(&mut self.0, declaration),
            Installer::Bound {
                signature,
                invoke,
                encoding,
            } => self.0.bind_owned(declaration, signature, invoke, encoding),
            Installer::Array(operation) => self.0.bind_array(declaration, operation),
            Installer::Collection(shape) => self.0.bind_collection(declaration, shape),
            Installer::CollectionDebug(preview) => {
                self.0.bind_collection_debug(declaration, preview)
            }
            Installer::Reduction(reduction) => self.0.bind_reduction(declaration, reduction),
            Installer::Task => return self.install_task(declaration),
            Installer::HostText(sink) => self
                .0
                .bind_host_text(declaration, move |text, _| sink(text)),
        }
        .map_err(|error| RuntimeError::metadata_conflict(error.to_string()))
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
        if actor.drive_bounded(256)? != DriveStatus::Idle {
            return Err("bundled Task probe did not finish within its drive budget".into());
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

    pub(super) fn into_native(self) -> NativeBindings {
        self.0
    }
}
