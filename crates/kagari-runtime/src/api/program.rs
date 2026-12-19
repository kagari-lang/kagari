pub(crate) mod inherent;
pub(crate) mod interface;
pub(crate) mod native_members;

#[cfg(test)]
mod reflection_tests;

use std::{any::Any, marker::PhantomData, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{evidence::Demands, program::CompactProgram, verify::VerifiedCompactProgram};
use kagari_exec::exports::path::PublicPathError;
use kagari_types::{
    arithmetic::OverflowPolicy,
    callable::Signature,
    ty::{Ty, TyKind},
};
use thiserror::Error;

use crate::{
    code::{
        LinkError, NamedEntry, ProgramImage, StagedProgram,
        reflection::{FunctionMetadata, ReflectedStruct, TypeMetadata, TypeMetadataError},
    },
    compact::jit::TieredStats,
    heap::page::PagePool,
    host::{HostFault, HostSchema},
    vm::{ExecutionError, RuntimeLimits, publication::SharedProgram as Publication},
};

#[cfg(feature = "patch-tests")]
use crate::compact::patch::PatchBase;

use super::{
    runtime::dynamic::Func,
    runtime::{
        Runtime,
        conversion::{CallParameters, CallResult},
        reflection::{StructField, StructFieldBindError},
    },
    value::{FutureRoot, Parameters, ValueType},
};

/// Detached linked code. Dedicated runtimes keep its exact image and have no
/// publication subscription. Conversion to shared mode preserves the lineage.
pub struct Program {
    linked: StagedProgram,
    pages: PagePool,
}

/// A shared publication with one canonical current image. Each runtime still
/// owns its own heap, statics, Host store and task scheduler.
#[derive(Clone)]
pub struct SharedProgram {
    publication: Arc<Publication>,
    pages: PagePool,
}

/// A prepared successor authorized for one exact base, not a new installation.
pub struct Update(pub(crate) StagedProgram);

/// The selected public path, signature, or Host schema was not bindable.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum BindError {
    #[error("no closed implementation at the verified public function path")]
    Missing,

    #[error("the named implementation does not match the requested signature")]
    Signature,

    #[error(transparent)]
    Host(#[from] HostFault),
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
    pub(super) fn new(linked: StagedProgram, pages: PagePool) -> Self {
        Self { linked, pages }
    }

    /// Return the runtime integer overflow policy recorded in this artifact.
    pub fn overflow_policy(&self) -> OverflowPolicy {
        self.linked.image.overflow
    }

    /// Create an isolated actor on this exact image with its own heap and limits.
    pub fn runtime(&self, limits: RuntimeLimits) -> Runtime {
        Runtime::dedicated(self.linked.image.clone(), limits, self.pages.clone())
    }

    /// Size in bytes of compiled body text for this image, excluding allocation overhead.
    pub fn native_code_bytes(&self) -> usize {
        self.linked.image.code.compiled().code_bytes()
    }

    /// Inspect this image's optional background compilation results.
    pub fn tiered_stats(&self) -> Option<TieredStats> {
        self.linked.image.code.compiled().stats()
    }

    /// Open the lineage for publication. Existing dedicated actors stay on their image.
    pub fn into_shared(self) -> SharedProgram {
        SharedProgram {
            publication: Arc::new(Publication::new(self.linked)),
            pages: self.pages,
        }
    }

    /// Bind a closed synchronous export for checked, dynamically typed calls.
    pub fn function(&self, path: &str) -> Result<Func, BindError> {
        dynamic_function(&self.linked, path)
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

    /// Bind a named function with the exact result of a verified public struct path.
    pub fn bind_struct<A: Parameters>(
        &self,
        function: &str,
        type_path: &str,
        arguments: &[Ty],
    ) -> Result<StructFunc<A>, StructBindError> {
        bind_struct(&self.linked, function, type_path, arguments)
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
        Ok(ExportBinding {
            entry: self.linked.bind_export(path).ok_or(BindError::Missing)?,
            image: self.linked.image.clone(),
        })
    }
}

impl SharedProgram {
    /// Return the integer overflow policy shared by every epoch of this installation.
    pub fn overflow_policy(&self) -> OverflowPolicy {
        self.publication.committed().image.overflow
    }

    /// Inspect the current publication, independent of actor adoption.
    pub fn tiered_stats(&self) -> Option<TieredStats> {
        self.publication.committed().image.code.compiled().stats()
    }

    /// Create an isolated actor that adopts this lineage's publications at execution boundaries.
    pub fn runtime(&self, limits: RuntimeLimits) -> Runtime {
        Runtime::actor(self.publication.clone(), limits, self.pages.clone())
    }

    /// Resolve the entry and its signature in one committed publication.
    pub fn function(&self, path: &str) -> Result<Func, BindError> {
        dynamic_function(&self.publication.committed(), path)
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

    /// Resolve both paths against the same committed publication.
    pub fn bind_struct<A: Parameters>(
        &self,
        function: &str,
        type_path: &str,
        arguments: &[Ty],
    ) -> Result<StructFunc<A>, StructBindError> {
        bind_struct(
            &self.publication.committed(),
            function,
            type_path,
            arguments,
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
        let (entry, image) = self
            .publication
            .bind_export(path)
            .ok_or(BindError::Missing)?;
        Ok(ExportBinding { entry, image })
    }

    /// Verify and link a detached draft against a single committed snapshot.
    /// Failure leaves the current publication untouched.
    pub fn prepare_update(
        &self,
        draft: CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Update, LinkError> {
        self.publication.prepare(cancel, |_| Ok(draft)).map(Update)
    }

    /// Build verified code using the concrete demands of one committed base.
    /// Linking uses that same base, even if a different
    /// publication commits during `build`. No publication lock is held during the callback.
    /// Errors from the builder are returned unchanged; cancellation and link errors
    /// are converted into `E`. A successful preparation does not publish the update.
    pub fn prepare_update_with<E: From<LinkError>>(
        &self,
        cancel: &CancellationToken,
        build: impl FnOnce(&Demands) -> Result<VerifiedCompactProgram, E>,
    ) -> Result<Update, E> {
        let base = self.publication.committed();
        base.prepare_verified_successor(cancel, build).map(Update)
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

    #[cfg(feature = "patch-tests")]
    pub fn patch_base(&self) -> PatchBase {
        PatchBase(self.publication.committed())
    }
}

fn bind_struct_field<T: ValueType>(
    program: &StagedProgram,
    type_path: &str,
    arguments: &[Ty],
    field: &str,
) -> Result<StructField<T>, StructFieldBindError> {
    let layout = program.reflected_struct(type_path, arguments)?;
    StructField::bind(Arc::new(layout), program.image.epoch(), field)
}

fn bind_struct<A: Parameters>(
    program: &StagedProgram,
    function: &str,
    type_path: &str,
    arguments: &[Ty],
) -> Result<StructFunc<A>, StructBindError> {
    let layout = program.reflected_struct(type_path, arguments)?;
    let binding = ExportBinding {
        entry: program.bind_export(function).ok_or(BindError::Missing)?,
        image: program.image.clone(),
    };
    binding.check_signature(layout.ty().clone(), A::matches)?;
    Ok(StructFunc {
        entry: binding.entry,
        layout: Arc::new(layout),
        signature: PhantomData,
    })
}

fn dynamic_function(program: &StagedProgram, path: &str) -> Result<Func, BindError> {
    let binding = ExportBinding {
        entry: program.bind_export(path).ok_or(BindError::Missing)?,
        image: program.image.clone(),
    };
    Func::bind(program, binding.entry, binding.signature()?)
}

struct ExportBinding {
    entry: NamedEntry,
    image: Arc<ProgramImage>,
}

impl ExportBinding {
    fn typed<A: CallParameters, R: CallResult>(
        self,
        leading: Option<&Ty>,
    ) -> Result<TypedFunc<A, R>, BindError> {
        let signature = self.signature()?;
        let params = match (leading, signature.params.as_slice()) {
            (None, params) => params,
            (Some(expected), [first, tail @ ..]) if first == expected => tail,
            _ => return Err(BindError::Signature),
        };
        if !A::accepts(params, &self.image) || !R::accepts_result(&signature.result, &self.image) {
            return Err(BindError::Signature);
        }
        Ok(TypedFunc {
            entry: self.entry,
            signature: PhantomData,
        })
    }

    fn scoped<T: Any + Send, A: CallParameters, R: CallResult>(
        self,
        schema: &Arc<HostSchema>,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        self.image
            .host_bindings()
            .ok_or(HostFault::MissingSchema)?
            .check_schema::<T>(schema)?;
        let function = self.typed::<A, R>(Some(schema.ty()))?;
        Ok(ScopedFunc {
            entry: function.entry,
            schema: schema.clone(),
            signature: PhantomData,
        })
    }

    fn inferred_scope<T: Any + Send, A: CallParameters, R: CallResult>(
        self,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        let Some(TyKind::Host(id)) = self.signature()?.params.first().map(Ty::kind) else {
            return Err(BindError::Signature);
        };
        let schema = self
            .image
            .host_bindings()
            .ok_or(HostFault::MissingSchema)?
            .schema_for_declaration(&id.declaration)?
            .clone();
        self.scoped(&schema)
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
            .ok_or(BindError::Missing)?;
        if body.is_async {
            return Err(BindError::Signature);
        }
        Ok(&body.signature)
    }
}
