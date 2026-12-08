use std::{any::Any, marker::PhantomData, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::program::CompactProgram;
use kagari_types::ty::Ty;
use thiserror::Error;

use crate::kernel::{
    code::{LinkError, NamedEntry, ProgramImage, StagedProgram},
    heap::page::PagePool,
    host::{HostFault, HostSchema},
    vm::{Fault, Limits, publication::SharedProgram as Publication},
};

use super::{
    runtime::Runtime,
    value::{Parameters, ValueType, future_of},
};

/// Detached linked code. Dedicated runtimes keep its exact image and have no
/// publication subscription. Conversion to shared mode preserves the lineage.
pub(in crate::kernel) struct Program {
    linked: StagedProgram,
    pages: PagePool,
}

/// A shared publication with one canonical current image. Each runtime still
/// owns its own heap, statics, Host store and task scheduler.
#[derive(Clone)]
pub(in crate::kernel) struct SharedProgram {
    publication: Arc<Publication>,
    pages: PagePool,
}

/// A prepared successor authorized for one exact base, not a new installation.
pub(in crate::kernel) struct Update(StagedProgram);

#[derive(Debug, Error, PartialEq, Eq)]
pub(in crate::kernel) enum BindError {
    #[error("no closed implementation at the verified public function path")]
    Missing,

    #[error("the named implementation does not match the requested signature")]
    Signature,

    #[error(transparent)]
    Host(#[from] HostFault),
}

/// Stable named slot with its introduction and lineage proof; owns no code.
pub(in crate::kernel) struct TypedFunc<A, R> {
    pub(super) entry: NamedEntry,
    signature: PhantomData<fn(A) -> R>,
}

/// A named `Future<R>` factory, not a handle to a particular created Future.
pub(in crate::kernel) struct AsyncFunc<A, R>(pub(super) TypedFunc<A, R>);

/// A synchronous entry with one leading Host parameter. This binds the schema,
/// not a Host payload or a scoped capability.
pub(in crate::kernel) struct ScopedFunc<T, A, R> {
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

    pub(in crate::kernel) fn runtime(&self, limits: Limits) -> Runtime {
        Runtime::dedicated(self.linked.image.clone(), limits, self.pages.clone())
    }

    pub(in crate::kernel) fn into_shared(self) -> SharedProgram {
        SharedProgram {
            publication: Arc::new(Publication::new(self.linked)),
            pages: self.pages,
        }
    }

    /// Bind a closed callable via its exact public path relative to the root.
    /// Neither an unexported declaration nor the separate `main` is a fallback.
    pub(in crate::kernel) fn bind<A: Parameters, R: ValueType>(
        &self,
        path: &str,
    ) -> Result<TypedFunc<A, R>, BindError> {
        self.binding(path)?.typed(R::ty())
    }

    pub(in crate::kernel) fn bind_async<A: Parameters, R: ValueType>(
        &self,
        path: &str,
    ) -> Result<AsyncFunc<A, R>, BindError> {
        self.binding(path)?.typed(future_of::<R>()).map(AsyncFunc)
    }

    pub(in crate::kernel) fn bind_scoped<T: Any + Send, A: Parameters, R: ValueType>(
        &self,
        path: &str,
        schema: &Arc<HostSchema>,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        self.binding(path)?.scoped(schema)
    }

    fn binding(&self, path: &str) -> Result<ExportBinding, BindError> {
        Ok(ExportBinding {
            entry: self.linked.bind_export(path).ok_or(BindError::Missing)?,
            image: self.linked.image.clone(),
        })
    }
}

impl SharedProgram {
    pub(in crate::kernel) fn runtime(&self, limits: Limits) -> Runtime {
        Runtime::actor(self.publication.clone(), limits, self.pages.clone())
    }

    /// Look up the path in the current publication. A retained binding keeps
    /// its selected declaration even if a later publication retargets the path.
    pub(in crate::kernel) fn bind<A: Parameters, R: ValueType>(
        &self,
        path: &str,
    ) -> Result<TypedFunc<A, R>, BindError> {
        self.binding(path)?.typed(R::ty())
    }

    pub(in crate::kernel) fn bind_async<A: Parameters, R: ValueType>(
        &self,
        path: &str,
    ) -> Result<AsyncFunc<A, R>, BindError> {
        self.binding(path)?.typed(future_of::<R>()).map(AsyncFunc)
    }

    pub(in crate::kernel) fn bind_scoped<T: Any + Send, A: Parameters, R: ValueType>(
        &self,
        path: &str,
        schema: &Arc<HostSchema>,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        self.binding(path)?.scoped(schema)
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
    pub(in crate::kernel) fn prepare_update(
        &self,
        draft: CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Update, LinkError> {
        self.publication.prepare(cancel, |_| Ok(draft)).map(Update)
    }

    pub(in crate::kernel) fn publish(&self, update: Update) -> Result<(), Fault> {
        self.publication.publish(update.0)
    }
}

struct ExportBinding {
    entry: NamedEntry,
    image: Arc<ProgramImage>,
}

impl ExportBinding {
    fn typed<A: Parameters, R>(self, result: Ty) -> Result<TypedFunc<A, R>, BindError> {
        self.check_signature(result, A::matches)?;
        Ok(TypedFunc {
            entry: self.entry,
            signature: PhantomData,
        })
    }

    fn scoped<T: Any + Send, A: Parameters, R: ValueType>(
        self,
        schema: &Arc<HostSchema>,
    ) -> Result<ScopedFunc<T, A, R>, BindError> {
        self.check_signature(
            R::ty(),
            |params| matches!(params, [host, tail @ ..] if host == schema.ty() && A::matches(tail)),
        )?;
        self.image
            .host_bindings()
            .ok_or(HostFault::MissingSchema)?
            .check_schema::<T>(schema)?;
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
        let body = self
            .image
            .resolve_named(&self.entry)
            .and_then(|slot| self.image.function(slot))
            .ok_or(BindError::Missing)?;
        if body.is_async
            || body.signature.result != result
            || !matches_params(&body.signature.params)
        {
            return Err(BindError::Signature);
        }
        Ok(())
    }
}
