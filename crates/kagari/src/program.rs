//! Executables and their actor-local execution policies.
#[cfg(all(feature = "aot-build", not(target_family = "wasm")))]
pub mod aot;
pub(crate) mod reload;

#[cfg(feature = "source")]
use crate::engine::source::replay::Replay;
use crate::{Result, Runtime, RuntimeLimits};
use kagari_exec::exports::path::PublicPathError;
use kagari_runtime::compact::{
    self, AsyncFunc, CallParameters, CallResult, ConversionLimits, Func, FunctionMetadata,
    ScopedFunc, StructField, StructFieldBindError, StructMethod, TypeMetadata, TypeMetadataError,
    TypedFunc, ValueType,
};
use kagari_types::ty::Ty;
#[cfg(feature = "source")]
use std::sync::{Arc, Mutex};
use std::{any::Any, result::Result as RustResult};

#[derive(Clone, Copy, Default)]
pub(crate) struct Limits {
    pub runtime: RuntimeLimits,
    pub conversion: ConversionLimits,
}

/// A detached executable. Actors created here keep this image across publication.
pub struct Program {
    pub(crate) inner: compact::Program,
    pub(crate) limits: Limits,
    #[cfg(feature = "source")]
    pub(crate) replay: Option<Replay>,
}

/// One live installation. Clones share the same publication history.
#[derive(Clone)]
pub struct SharedProgram {
    inner: compact::SharedProgram,
    #[cfg(feature = "source")]
    replay: Arc<Mutex<Option<Arc<Replay>>>>,
    limits: Limits,
}

impl Program {
    /// Move this image into a new installation. Existing actors remain detached.
    pub fn into_shared(self) -> SharedProgram {
        SharedProgram {
            inner: self.inner.into_shared(),
            limits: self.limits,
            #[cfg(feature = "source")]
            replay: Arc::new(Mutex::new(self.replay.map(Arc::new))),
        }
    }
}

mod sealed {
    pub trait Sealed {}
}

/// Each lookup resolves against a single committed image. Handles can be reused
/// by actors in the same lineage, subject to the handle's introduction revision.
pub trait Executable: sealed::Sealed {
    /// Bind a synchronous function to its exact script signature.
    fn bind<A: CallParameters, R: CallResult>(&self, path: &str) -> Result<TypedFunc<A, R>>;

    /// Bind a Future factory for submission to an actor. Borrowed inputs live only
    /// through the factory call. The actor converts the completed result to `R`.
    fn bind_async<A: CallParameters, R: CallResult>(&self, path: &str) -> Result<AsyncFunc<A, R>>;

    /// Bind a Host receiver followed by the arguments in `A`.
    fn bind_scoped<T: Any + Send, A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<ScopedFunc<T, A, R>>;

    /// Bind a dynamic call and inspect its supported signature.
    fn function(&self, path: &str) -> Result<Func>;

    /// Bind a method without type arguments.
    fn bind_method<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        name: &str,
    ) -> Result<StructMethod<A, R>> {
        self.bind_method_with_types(ty, &[], name, &[])
    }

    /// Bind a public associated function without type arguments.
    fn bind_associated<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        name: &str,
    ) -> Result<TypedFunc<A, R>> {
        self.bind_associated_with_types(ty, &[], name, &[])
    }

    /// Bind a method on an already linked closed application.
    fn bind_method_with_types<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        owner_args: &[Ty],
        name: &str,
        args: &[Ty],
    ) -> Result<StructMethod<A, R>>;

    /// Bind an associated function on an already linked closed application.
    fn bind_associated_with_types<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        owner_args: &[Ty],
        name: &str,
        args: &[Ty],
    ) -> Result<TypedFunc<A, R>>;

    /// Inspect a public function with no type arguments.
    fn function_metadata(&self, path: &str) -> RustResult<FunctionMetadata, PublicPathError>;

    /// Inspect a function exported for this exact set of type arguments.
    fn function_metadata_with_types(
        &self,
        path: &str,
        args: &[Ty],
    ) -> RustResult<FunctionMetadata, PublicPathError>;

    /// Inspect a linked public type.
    fn public_type(&self, path: &str, args: &[Ty]) -> RustResult<TypeMetadata, TypeMetadataError>;

    /// Resolve a typed public field.
    fn bind_struct_field<T: ValueType>(
        &self,
        path: &str,
        args: &[Ty],
        field: &str,
    ) -> RustResult<StructField<T>, StructFieldBindError>;
}

macro_rules! executable {
    ($ty:ty) => {
        impl $ty {
            /// Exact predecessor for encoding an independent patch, or `None`
            /// for an execution-only installation. It conveys no write authority.
            pub fn patch_predecessor(&self) -> Option<[u8; 32]> {
                self.inner.patch_predecessor()
            }

            /// Whether ordinary integer arithmetic in this executable checks overflow.
            /// The setting is fixed across compatible updates.
            pub fn overflow_checks(&self) -> bool {
                self.inner.overflow_policy().is_checked()
            }

            /// Create an isolated Runtime with the engine's defaults.
            pub fn actor(&self) -> Runtime {
                self.actor_with_limits(self.limits.runtime)
            }

            /// Override execution limits for this actor only.
            pub fn actor_with_limits(&self, limits: RuntimeLimits) -> Runtime {
                self.inner
                    .runtime(limits)
                    .with_conversion_limits(self.limits.conversion)
            }
        }

        impl sealed::Sealed for $ty {}

        impl Executable for $ty {
            fn bind<A: CallParameters, R: CallResult>(
                &self,
                path: &str,
            ) -> Result<TypedFunc<A, R>> {
                Ok(self.inner.bind(path)?)
            }

            fn bind_async<A: CallParameters, R: CallResult>(
                &self,
                path: &str,
            ) -> Result<AsyncFunc<A, R>> {
                Ok(self.inner.bind_async(path)?)
            }

            fn bind_scoped<T: Any + Send, A: CallParameters, R: CallResult>(
                &self,
                path: &str,
            ) -> Result<ScopedFunc<T, A, R>> {
                Ok(self.inner.bind_scoped_from_signature(path)?)
            }

            fn function(&self, path: &str) -> Result<Func> {
                Ok(self.inner.function(path)?)
            }

            fn bind_method_with_types<A: CallParameters, R: CallResult>(
                &self,
                ty: &str,
                owner_args: &[Ty],
                name: &str,
                args: &[Ty],
            ) -> Result<StructMethod<A, R>> {
                Ok(self.inner.bind_method(ty, owner_args, name, args)?)
            }

            fn bind_associated_with_types<A: CallParameters, R: CallResult>(
                &self,
                ty: &str,
                owner_args: &[Ty],
                name: &str,
                args: &[Ty],
            ) -> Result<TypedFunc<A, R>> {
                Ok(self
                    .inner
                    .bind_associated_function(ty, owner_args, name, args)?)
            }

            fn function_metadata(
                &self,
                path: &str,
            ) -> RustResult<FunctionMetadata, PublicPathError> {
                self.inner.function_metadata(path)
            }

            fn function_metadata_with_types(
                &self,
                path: &str,
                args: &[Ty],
            ) -> RustResult<FunctionMetadata, PublicPathError> {
                self.inner.function_metadata_with_types(path, args)
            }

            fn public_type(
                &self,
                path: &str,
                args: &[Ty],
            ) -> RustResult<TypeMetadata, TypeMetadataError> {
                self.inner.public_type(path, args)
            }

            fn bind_struct_field<T: ValueType>(
                &self,
                path: &str,
                args: &[Ty],
                field: &str,
            ) -> RustResult<StructField<T>, StructFieldBindError> {
                self.inner.bind_struct_field(path, args, field)
            }
        }
    };
}

executable!(Program);
executable!(SharedProgram);
