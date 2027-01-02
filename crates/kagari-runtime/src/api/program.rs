pub(crate) mod inherent;
pub(crate) mod interface;
pub(crate) mod native_members;

#[cfg(test)]
mod reflection_tests;

use std::{any::Any, marker::PhantomData, sync::Arc};

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_exec::exports::path::PublicPathError;
use kagari_types::{
    arithmetic::OverflowPolicy,
    callable::Signature,
    ty::{Ty, TyKind},
};
use thiserror::Error;

use crate::{
    code::{
        Draft, NamedEntry, Published, Revision,
        reflection::{FunctionMetadata, ReflectedStruct, TypeMetadata, TypeMetadataError},
    },
    compact::jit::TieredStats,
    host::{HostFault, HostSchema},
    vm::{ActorData, ExecutionError, RuntimeLimits, Vm, publication::SharedProgram as Publication},
};

use crate::compact::patch::PatchBase;

use super::{
    runtime::{
        Runtime,
        conversion::{CallParameters, CallResult},
        dynamic::{Func, host::DynamicHostTypeId},
        reflection::{StructField, StructFieldBindError},
    },
    value::{FutureRoot, ValueType},
};

/// Detached linked code. Dedicated runtimes keep its exact image and have no
/// publication subscription. Conversion to shared mode preserves the lineage.
pub struct Program {
    linked: Published,
}

/// A shared publication with one canonical current image. Each runtime still
/// owns its own heap, statics, Host store and task scheduler.
#[derive(Clone)]
pub struct SharedProgram {
    publication: Arc<Publication>,
}

/// A prepared successor authorized for one exact base, not a new installation.
pub struct Update(pub(crate) Draft);

/// The selected public path, signature, or Host schema was not bindable.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum BindError {
    #[error("no closed implementation at the verified public function path")]
    Missing,

    #[error("invalid public function lookup: {0:?}")]
    Path(PublicPathError),

    #[error("the named implementation does not match the requested signature")]
    Signature,

    #[error(transparent)]
    Host(#[from] HostFault),
}

impl From<PublicPathError> for BindError {
    fn from(error: PublicPathError) -> Self {
        match error {
            PublicPathError::NotFound => Self::Missing,
            other => Self::Path(other),
        }
    }
}

/// Stable named slot with its introduction and lineage proof; owns no code.
pub struct TypedFunc<A, R> {
    pub(super) entry: NamedEntry,
    signature: PhantomData<fn(A) -> R>,
}

/// A named `Future<R>` factory, not a handle to a particular created Future.
pub struct AsyncFunc<A, R>(pub(super) TypedFunc<A, FutureRoot<R>>);

/// A synchronous named function returning a verified public struct application.
pub struct StructFunc<A> {
    pub(super) entry: NamedEntry,
    pub(super) layout: Arc<ReflectedStruct>,
    signature: PhantomData<fn(A)>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum StructBindError {
    #[error(transparent)]
    Type(#[from] TypeMetadataError),

    #[error(transparent)]
    Function(#[from] BindError),
}

/// A synchronous entry with one leading Host parameter. This binds the schema,
/// not a Host payload or a scoped capability.
pub struct ScopedFunc<T, A, R> {
    pub(super) entry: NamedEntry,
    pub(super) schema: Arc<HostSchema>,
    signature: PhantomData<fn(&mut T, A) -> R>,
}

impl<A, R> Clone for TypedFunc<A, R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A, R> Copy for TypedFunc<A, R> {}

impl<A, R> Clone for AsyncFunc<A, R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A, R> Copy for AsyncFunc<A, R> {}

// Reuse the kernel's value-only proof rather than introducing another ID or
// owning an allocation per binding. Derive these at its owner on cutover.
impl Clone for NamedEntry {
    fn clone(&self) -> Self {
        *self
    }
}

impl Copy for NamedEntry {}

impl Program {
    /// Digest for independent patch encoding, absent on fixed installations.
    pub fn patch_predecessor(&self) -> Option<[u8; 32]> {
        Some(self.linked.directory().ok()?.predecessor())
    }

    pub(super) fn new(linked: Published) -> Self {
        Self { linked }
    }

    /// Return the runtime integer overflow policy recorded in this artifact.
    pub fn overflow_policy(&self) -> OverflowPolicy {
        self.linked.revision.code.overflow
    }

    /// Create an isolated actor on this exact image with its own heap and limits.
    pub fn runtime(&self, limits: RuntimeLimits) -> Runtime {
        Runtime::new(Vm::dedicated(self.linked.revision.clone(), limits))
    }

    /// Size in bytes of compiled body text for this image, excluding allocation overhead.
    pub fn native_code_bytes(&self) -> usize {
        self.linked.revision.compiled.code_bytes()
    }

    /// Inspect this image's optional background compilation results.
    pub fn tiered_stats(&self) -> Option<TieredStats> {
        self.linked.revision.compiled.stats()
    }

    /// Open the lineage for publication. Existing dedicated actors stay on their image.
    pub fn into_shared(self) -> SharedProgram {
        SharedProgram {
            publication: Arc::new(Publication::new(self.linked)),
        }
    }

    /// Bind a closed synchronous export for checked, dynamically typed calls.
    pub fn function(&self, path: &str) -> Result<Func, BindError> {
        dynamic_function(&self.linked, path, false)
    }

    /// Bind a closed Future factory and its dynamic output descriptor.
    pub fn async_function(&self, path: &str) -> Result<Func, BindError> {
        dynamic_function(&self.linked, path, true)
    }

    /// Inspect a public function with no type arguments in this image.
    pub fn function_metadata(&self, path: &str) -> Result<FunctionMetadata, PublicPathError> {
        self.function_metadata_with_types(path, &[])
    }

    /// Inspect a public application with these exact concrete arguments.
    pub fn function_metadata_with_types(
        &self,
        path: &str,
        arguments: &[Ty],
    ) -> Result<FunctionMetadata, PublicPathError> {
        self.linked.function_metadata(path, arguments)
    }

    /// Describe a public script struct application and its public fields. Closed
    /// aliases take no arguments; declarations need an already linked application.
    pub fn public_type(
        &self,
        path: &str,
        arguments: &[Ty],
    ) -> Result<TypeMetadata, TypeMetadataError> {
        self.linked.public_type(path, arguments)
    }

    /// Bind a public field for objects allocated by this publication.
    pub fn bind_struct_field<T: ValueType>(
        &self,
        type_path: &str,
        arguments: &[Ty],
        field: &str,
    ) -> Result<StructField<T>, StructFieldBindError> {
        bind_struct_field(&self.linked, type_path, arguments, field)
    }

    /// Infer the exported struct application from the verified return type.
    pub fn bind_struct<A: CallParameters>(
        &self,
        function: &str,
    ) -> Result<StructFunc<A>, StructBindError> {
        bind_struct(&self.linked, function, None)
    }

    /// Require the exact result of a verified public struct path.
    pub fn bind_struct_as<A: CallParameters>(
        &self,
        function: &str,
        type_path: &str,
        arguments: &[Ty],
    ) -> Result<StructFunc<A>, StructBindError> {
        bind_struct(&self.linked, function, Some((type_path, arguments)))
    }

    /// Bind a closed callable via its exact public path relative to the root.
    /// Neither an unexported declaration nor the separate `main` is a fallback.
    pub fn bind<A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<TypedFunc<A, R>, BindError> {
        self.binding(path)?.typed(None)
    }

    /// Bind a public Future factory, resolving its arguments and output against this image.
    pub fn bind_async<A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<AsyncFunc<A, R>, BindError> {
        self.binding(path)?.typed(None).map(AsyncFunc)
    }

    /// Bind a public function whose leading argument matches the installed Host schema.
    pub fn bind_scoped<T: Any + Send, A: CallParameters, R: CallResult>(
        &self,
        path: &str,
        schema: &Arc<HostSchema>,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        self.binding(path)?.scoped(schema)
    }

    /// Select the leading Host declaration from this function's verified signature.
    pub fn bind_scoped_from_signature<T: Any + Send, A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        self.binding(path)?.inferred_scope()
    }

    fn binding(&self, path: &str) -> Result<ExportBinding, BindError> {
        ExportBinding::new(&self.linked, path)
    }
}

impl SharedProgram {
    /// Return the integer overflow policy shared by every epoch of this installation.
    pub fn overflow_policy(&self) -> OverflowPolicy {
        self.publication.snapshot().code.overflow
    }

    /// Inspect the current publication, independent of actor adoption.
    pub fn tiered_stats(&self) -> Option<TieredStats> {
        self.publication.snapshot().compiled.stats()
    }

    /// Create an isolated actor that adopts this lineage's publications at execution boundaries.
    pub fn runtime(&self, limits: RuntimeLimits) -> Runtime {
        Runtime::new(Vm::actor(self.publication.clone(), limits))
    }

    /// Create a live actor owning one Rust value outside its managed heap.
    pub fn runtime_with_data<T: Any + Send>(&self, limits: RuntimeLimits, data: T) -> Runtime {
        let mut vm = Vm::actor(self.publication.clone(), limits);
        vm.actor_data = ActorData::new(data);
        Runtime::new(vm)
    }

    /// Capture one committed image and create fresh, independent execution
    /// state. This actor keeps the image even when the installation advances.
    pub fn fixed_runtime(&self, limits: RuntimeLimits) -> Runtime {
        Runtime::new(Vm::dedicated(self.publication.snapshot(), limits))
    }

    /// Pin one committed revision and supply actor-local Rust data.
    pub fn fixed_runtime_with_data<T: Any + Send>(
        &self,
        limits: RuntimeLimits,
        data: T,
    ) -> Runtime {
        let mut vm = Vm::dedicated(self.publication.snapshot(), limits);
        vm.actor_data = ActorData::new(data);
        Runtime::new(vm)
    }

    /// Select an exact Host declaration in this installation, not by payload type.
    pub fn dynamic_host_type<T: Any + Send>(
        &self,
        id: &DefinitionId,
    ) -> Result<DynamicHostTypeId<T>, BindError> {
        DynamicHostTypeId::bind(&self.publication.committed(), id)
    }

    /// Resolve the entry and its signature in one committed publication.
    pub fn function(&self, path: &str) -> Result<Func, BindError> {
        dynamic_function(&self.publication.committed(), path, false)
    }

    /// Resolve the Future factory and its output in one committed publication.
    pub fn async_function(&self, path: &str) -> Result<Func, BindError> {
        dynamic_function(&self.publication.committed(), path, true)
    }

    /// Inspect a closed function in the current committed publication.
    pub fn function_metadata(&self, path: &str) -> Result<FunctionMetadata, PublicPathError> {
        self.function_metadata_with_types(path, &[])
    }

    /// Resolve a closed export in one publication.
    pub fn function_metadata_with_types(
        &self,
        path: &str,
        arguments: &[Ty],
    ) -> Result<FunctionMetadata, PublicPathError> {
        self.publication
            .committed()
            .function_metadata(path, arguments)
    }

    /// Describe a public script struct application in the current committed publication.
    pub fn public_type(
        &self,
        path: &str,
        arguments: &[Ty],
    ) -> Result<TypeMetadata, TypeMetadataError> {
        self.publication.committed().public_type(path, arguments)
    }

    /// Bind a public field for objects allocated by this publication.
    pub fn bind_struct_field<T: ValueType>(
        &self,
        type_path: &str,
        arguments: &[Ty],
        field: &str,
    ) -> Result<StructField<T>, StructFieldBindError> {
        bind_struct_field(&self.publication.committed(), type_path, arguments, field)
    }

    /// Infer the exported struct application in the same publication as the function.
    pub fn bind_struct<A: CallParameters>(
        &self,
        function: &str,
    ) -> Result<StructFunc<A>, StructBindError> {
        bind_struct(&self.publication.committed(), function, None)
    }

    /// Resolve both paths against the same committed publication and require an exact match.
    pub fn bind_struct_as<A: CallParameters>(
        &self,
        function: &str,
        type_path: &str,
        arguments: &[Ty],
    ) -> Result<StructFunc<A>, StructBindError> {
        bind_struct(
            &self.publication.committed(),
            function,
            Some((type_path, arguments)),
        )
    }

    /// Look up the path in the current publication. A retained binding keeps
    /// its selected declaration even if a later publication retargets the path.
    pub fn bind<A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<TypedFunc<A, R>, BindError> {
        self.binding(path)?.typed(None)
    }

    /// Bind a public Future factory, resolving its arguments and output in the current publication.
    pub fn bind_async<A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<AsyncFunc<A, R>, BindError> {
        self.binding(path)?.typed(None).map(AsyncFunc)
    }

    /// Bind the public scoped Host function in the current publication.
    pub fn bind_scoped<T: Any + Send, A: CallParameters, R: CallResult>(
        &self,
        path: &str,
        schema: &Arc<HostSchema>,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        self.binding(path)?.scoped(schema)
    }

    /// Select the leading Host declaration from this function's verified signature.
    pub fn bind_scoped_from_signature<T: Any + Send, A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        self.binding(path)?.inferred_scope()
    }

    fn binding(&self, path: &str) -> Result<ExportBinding, BindError> {
        let (entry, image) = self.publication.bind_export(path)?;
        Ok(ExportBinding { entry, image })
    }

    /// Digest for independent patch encoding against the current publication.
    pub fn patch_predecessor(&self) -> Option<[u8; 32]> {
        Some(self.publication.committed().directory().ok()?.predecessor())
    }

    /// Publish only against the exact base used to prepare the update. A stale
    /// or foreign update is rejected without changing the current publication.
    /// A fallback AOT successor published from bytecode has no native image of its own.
    pub fn publish(&self, update: Update) -> Result<(), ExecutionError> {
        self.publish_with_cancel(update, &CancellationToken::default())
    }

    /// Check cancellation while holding the publication lock at commit.
    pub fn publish_with_cancel(
        &self,
        update: Update,
        cancel: &CancellationToken,
    ) -> Result<(), ExecutionError> {
        self.publication
            .publish_checked(update.0, cancel)
            .map_err(Into::into)
    }

    /// Capture an exact base before verifying a change outside the publication lock.
    pub fn patch_base(&self) -> PatchBase {
        PatchBase(self.publication.committed())
    }
}

fn bind_struct_field<T: ValueType>(
    program: &Published,
    type_path: &str,
    arguments: &[Ty],
    field: &str,
) -> Result<StructField<T>, StructFieldBindError> {
    let layout = program.reflected_struct(type_path, arguments)?;
    StructField::bind(Arc::new(layout), program.revision.epoch(), field)
}

fn bind_struct<A: CallParameters>(
    program: &Published,
    function: &str,
    target: Option<(&str, &[Ty])>,
) -> Result<StructFunc<A>, StructBindError> {
    let expected = target
        .map(|(path, arguments)| program.reflected_struct(path, arguments))
        .transpose()?;
    let binding = ExportBinding::new(program, function)?;
    let signature = binding.signature()?;
    if !A::accepts(&signature.params, &binding.image) {
        return Err(BindError::Signature.into());
    }
    let layout = match expected {
        Some(layout) if layout.ty() == &signature.result => layout,
        Some(_) => return Err(BindError::Signature.into()),
        None => {
            let build = program
                .exported_layout(&signature.result)
                .ok_or(BindError::Signature)?;
            build()
        }
    };
    Ok(StructFunc {
        entry: binding.entry,
        layout: Arc::new(layout),
        signature: PhantomData,
    })
}

fn dynamic_function(program: &Published, path: &str, is_async: bool) -> Result<Func, BindError> {
    let binding = ExportBinding::new(program, path)?;
    Func::bind(program, binding.entry, binding.signature()?, is_async)
}

struct ExportBinding {
    entry: NamedEntry,
    image: Arc<Revision>,
}

impl ExportBinding {
    fn new(program: &Published, path: &str) -> Result<Self, BindError> {
        Ok(Self {
            entry: program.bind_export(path)?,
            image: program.revision.clone(),
        })
    }

    fn typed<A: CallParameters, R: CallResult>(
        self,
        leading: Option<&Ty>,
    ) -> Result<TypedFunc<A, R>, BindError> {
        self.check_types::<A, R>(self.signature()?, leading)?;
        Ok(TypedFunc {
            entry: self.entry,
            signature: PhantomData,
        })
    }

    fn check_types<A: CallParameters, R: CallResult>(
        &self,
        signature: &Signature,
        leading: Option<&Ty>,
    ) -> Result<(), BindError> {
        let params = match (leading, signature.params.as_slice()) {
            (None, params) => params,
            (Some(expected), [first, tail @ ..]) if first == expected => tail,
            _ => return Err(BindError::Signature),
        };
        if !A::accepts(params, &self.image) || !R::accepts_result(&signature.result, &self.image) {
            return Err(BindError::Signature);
        }
        Ok(())
    }

    fn scoped<T: Any + Send, A: CallParameters, R: CallResult>(
        self,
        schema: &Arc<HostSchema>,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        self.image
            .host_bindings()
            .ok_or(HostFault::MissingSchema)?
            .check_schema::<T>(schema)?;
        self.scoped_entry(self.signature()?, schema)
    }

    fn inferred_scope<T: Any + Send, A: CallParameters, R: CallResult>(
        self,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        let signature = self.signature()?;
        let Some(TyKind::Host(id)) = signature.params.first().map(Ty::kind) else {
            return Err(BindError::Signature);
        };
        let hosts = self.image.host_bindings().ok_or(HostFault::MissingSchema)?;
        let schema = hosts.schema_for_declaration(&id.declaration)?;
        hosts.check_schema::<T>(schema)?;
        self.scoped_entry(signature, schema)
    }

    fn scoped_entry<T: Any + Send, A: CallParameters, R: CallResult>(
        &self,
        signature: &Signature,
        schema: &Arc<HostSchema>,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        self.check_types::<A, R>(signature, Some(schema.ty()))?;
        Ok(ScopedFunc {
            entry: self.entry,
            schema: schema.clone(),
            signature: PhantomData,
        })
    }

    fn check_signature(
        &self,
        result: Ty,
        matches_params: impl FnOnce(&[Ty]) -> bool,
    ) -> Result<(), BindError> {
        let signature = self.signature()?;
        if signature.result != result || !matches_params(&signature.params) {
            return Err(BindError::Signature);
        }
        Ok(())
    }

    fn signature(&self) -> Result<&Signature, BindError> {
        let body = self
            .image
            .resolve_named(&self.entry)
            .and_then(|slot| self.image.function(slot))
            .ok_or(PublicPathError::InvalidGraph)?;
        if body.is_async {
            return Err(BindError::Signature);
        }
        Ok(&body.signature)
    }
}
