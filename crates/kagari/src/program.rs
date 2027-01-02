//! Executables and their actor-local execution policies.
#[cfg(all(feature = "aot-build", not(target_family = "wasm")))]
pub mod aot;
#[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
mod debug;
pub(crate) mod reload;

#[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
use self::debug::Server;
#[cfg(feature = "source")]
use crate::engine::source::replay::SourceState;
use crate::{Engine, Error, Result, Runtime, RuntimeLimits, module};
use kagari_base::identity::DefinitionKind;
#[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
use kagari_bytecode::source_package::SourcePackage;
use kagari_exec::exports::path::PublicPathError;
use kagari_runtime::compact::{
    self, AsyncFunc, AsyncStructMethod, BindError, CallParameters, CallResult, ConversionLimits,
    DynamicHostTypeId, Func, FunctionMetadata, ScopedFunc, StructField, StructFunc, StructMethod,
    TypeMetadata, TypeMetadataError, TypedFunc, ValueType,
};
use kagari_types::ty::Ty;
#[cfg(any(
    feature = "source",
    all(feature = "debug-server", not(target_family = "wasm"))
))]
use std::sync::Arc;
#[cfg(feature = "source")]
use std::sync::Mutex;
use std::{any::Any, result::Result as RustResult};

#[derive(Clone, Copy, Default)]
pub(crate) struct Limits {
    pub runtime: RuntimeLimits,
    pub conversion: ConversionLimits,
}

/// One live installation. Clones share the same code and publication history.
/// Each actor owns independent mutable state and follows compatible updates
/// unless created with [`Program::fixed_actor`].
#[derive(Clone)]
pub struct Program {
    inner: compact::SharedProgram,
    #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
    debug: Option<Arc<Server>>,
    #[cfg(feature = "source")]
    replay: Arc<Mutex<Option<SourceState>>>,
    limits: Limits,
}

fn optional<T>(binding: RustResult<T, BindError>) -> Result<Option<T>> {
    match binding {
        Ok(handle) => Ok(Some(handle)),
        Err(BindError::Missing) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

impl Program {
    pub(crate) fn new(
        inner: compact::Program,
        engine: &Engine,
        #[cfg(feature = "source")] replay: Option<SourceState>,
        #[cfg(all(feature = "debug-server", not(target_family = "wasm")))] attachment: Option<
            SourcePackage,
        >,
    ) -> Self {
        Self {
            inner: inner.into_shared(),
            #[cfg(feature = "source")]
            replay: Arc::new(Mutex::new(replay)),
            limits: engine.0.limits,
            #[cfg(all(feature = "debug-server", not(target_family = "wasm")))]
            debug: engine
                .0
                .debug_server
                .map(|addr| Arc::new(Server::new(addr, attachment))),
        }
    }

    #[cfg(all(test, feature = "source"))]
    pub(crate) fn into_replay_parts(self) -> (compact::SharedProgram, Option<SourceState>) {
        let replay = self.replay.lock().unwrap().clone();
        (self.inner, replay)
    }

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

    /// Create an isolated Runtime that adopts updates at outer execution boundaries.
    pub fn actor(&self) -> Runtime {
        self.actor_with_limits(self.limits.runtime)
    }

    /// Override execution limits for this actor only.
    pub fn actor_with_limits(&self, limits: RuntimeLimits) -> Runtime {
        self.inner
            .runtime(limits)
            .with_conversion_limits(self.limits.conversion)
    }

    /// Create a live actor owning one Rust value. Synchronous callbacks
    /// receiving a context can borrow the value by its exact type. Reload
    /// preserves it. The value is dropped with the actor, outside the GC.
    ///
    /// ```
    /// # #[cfg(feature = "source")]
    /// # fn main() -> kagari::Result<()> {
    /// use kagari::prelude::*;
    ///
    /// struct Room { score: i32 }
    ///
    /// let engine = Engine::builder()
    ///     .module("game", |m| {
    ///         m.func_with_ctx("add_score", |cx: &mut NativeCtx<'_, '_>, n: i32| {
    ///             let room = cx.actor_data_mut::<Room>()?;
    ///             room.score = room.score.saturating_add(n);
    ///             Ok::<_, NativeFault>(room.score)
    ///         })
    ///     })?
    ///     .build()?;
    /// let program = engine.compile(
    ///     "use game::add_score; pub fn reward(n: i32) -> i32 { add_score(n) }"
    /// )?;
    /// let reward = program.bind::<(i32,), i32>("reward")?;
    /// let mut a = program.actor_with_data(Room { score: 0 });
    /// let mut b = program.actor_with_data(Room { score: 100 });
    /// assert_eq!(a.call(reward, (5,))?, 5);
    /// assert_eq!(b.call(reward, (5,))?, 105);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "source"))]
    /// # fn main() {}
    /// ```
    pub fn actor_with_data<T: Any + Send>(&self, data: T) -> Runtime {
        self.actor_with_limits_and_data(self.limits.runtime, data)
    }

    /// Supply Rust data and override execution limits for this actor only.
    /// Value conversions still use the engine's conversion limits.
    pub fn actor_with_limits_and_data<T: Any + Send>(
        &self,
        limits: RuntimeLimits,
        data: T,
    ) -> Runtime {
        self.inner
            .runtime_with_data(limits, data)
            .with_conversion_limits(self.limits.conversion)
    }

    /// Start a fresh Runtime pinned to the current code. No heap or
    /// static state is copied, and later publications have no effect.
    pub fn fixed_actor(&self) -> Runtime {
        self.fixed_actor_with_limits(self.limits.runtime)
    }

    /// Pin the current code with custom execution limits for this actor.
    pub fn fixed_actor_with_limits(&self, limits: RuntimeLimits) -> Runtime {
        self.inner
            .fixed_runtime(limits)
            .with_conversion_limits(self.limits.conversion)
    }

    /// Pin the current revision with actor-local Rust data and engine defaults.
    pub fn fixed_actor_with_data<T: Any + Send>(&self, data: T) -> Runtime {
        self.fixed_actor_with_limits_and_data(self.limits.runtime, data)
    }

    /// Pin the current revision with custom execution limits and actor-local Rust data.
    pub fn fixed_actor_with_limits_and_data<T: Any + Send>(
        &self,
        limits: RuntimeLimits,
        data: T,
    ) -> Runtime {
        self.inner
            .fixed_runtime_with_data(limits, data)
            .with_conversion_limits(self.limits.conversion)
    }

    /// Bind a synchronous function to its exact script signature.
    pub fn bind<A: CallParameters, R: CallResult>(&self, path: &str) -> Result<TypedFunc<A, R>> {
        Ok(self.inner.bind(path)?)
    }

    /// Bind a Future factory for submission to an actor. Borrowed inputs live only
    /// through the factory call. The actor converts the completed result to `R`.
    pub fn bind_async<A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<AsyncFunc<A, R>> {
        Ok(self.inner.bind_async(path)?)
    }

    /// Bind a Host receiver followed by the arguments in `A`.
    pub fn bind_scoped<T: Any + Send, A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<ScopedFunc<T, A, R>> {
        Ok(self.inner.bind_scoped_from_signature(path)?)
    }

    /// Bind a qualified Host declaration (e.g. `game::Player`) to this installation.
    /// Several declarations may use the same Rust payload type.
    pub fn dynamic_host_type<T: Any + Send>(&self, path: &str) -> Result<DynamicHostTypeId<T>> {
        let (module, name) = path
            .rsplit_once("::")
            .ok_or(Error::Bind(BindError::Missing))?;
        let id = module::owner(module)?
            .child(DefinitionKind::HostType, name, 0)
            .map_err(|_| Error::Bind(BindError::Missing))?;
        Ok(self.inner.dynamic_host_type(&id)?)
    }

    /// Bind a synchronous dynamic call and inspect its supported signature.
    pub fn function(&self, path: &str) -> Result<Func> {
        Ok(self.inner.function(path)?)
    }

    /// Bind a dynamic Future factory. The result descriptor describes its completed value.
    pub fn async_function(&self, path: &str) -> Result<Func> {
        Ok(self.inner.async_function(path)?)
    }

    /// Like [`Self::bind`], returning `None` only for a missing export.
    pub fn try_bind<A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<Option<TypedFunc<A, R>>> {
        optional(self.inner.bind(path))
    }

    /// Like [`Self::bind_async`], returning `None` only for a missing export.
    pub fn try_bind_async<A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<Option<AsyncFunc<A, R>>> {
        optional(self.inner.bind_async(path))
    }

    /// Like [`Self::bind_scoped`], preserving Host schema and signature errors.
    pub fn try_bind_scoped<T: Any + Send, A: CallParameters, R: CallResult>(
        &self,
        path: &str,
    ) -> Result<Option<ScopedFunc<T, A, R>>> {
        optional(self.inner.bind_scoped_from_signature(path))
    }

    /// Like [`Self::function`], returning `None` only for a missing export.
    pub fn try_function(&self, path: &str) -> Result<Option<Func>> {
        optional(self.inner.function(path))
    }

    /// Like [`Self::async_function`], returning `None` only for a missing export.
    pub fn try_async_function(&self, path: &str) -> Result<Option<Func>> {
        optional(self.inner.async_function(path))
    }

    /// Bind a method without type arguments.
    pub fn bind_method<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        name: &str,
    ) -> Result<StructMethod<A, R>> {
        self.bind_method_with_types(ty, &[], name, &[])
    }

    /// Bind a public associated function without type arguments.
    pub fn bind_associated<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        name: &str,
    ) -> Result<TypedFunc<A, R>> {
        self.bind_associated_with_types(ty, &[], name, &[])
    }

    /// Bind a method on an already linked closed application.
    pub fn bind_method_with_types<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        owner_args: &[Ty],
        name: &str,
        args: &[Ty],
    ) -> Result<StructMethod<A, R>> {
        Ok(self.inner.bind_method(ty, owner_args, name, args)?)
    }

    /// Bind an associated function on an already linked closed application.
    pub fn bind_associated_with_types<A: CallParameters, R: CallResult>(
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

    /// Bind an instance Future factory without type arguments.
    pub fn bind_async_method<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        name: &str,
    ) -> Result<AsyncStructMethod<A, R>> {
        self.bind_async_method_with_types(ty, &[], name, &[])
    }

    /// Bind a linked instance Future factory with exact owner and member arguments.
    pub fn bind_async_method_with_types<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        owner_args: &[Ty],
        name: &str,
        args: &[Ty],
    ) -> Result<AsyncStructMethod<A, R>> {
        Ok(self.inner.bind_async_method(ty, owner_args, name, args)?)
    }

    /// Bind an associated Future factory without type arguments.
    pub fn bind_async_associated<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        name: &str,
    ) -> Result<AsyncFunc<A, R>> {
        self.bind_async_associated_with_types(ty, &[], name, &[])
    }

    /// Bind a linked associated Future factory with exact owner and member arguments.
    pub fn bind_async_associated_with_types<A: CallParameters, R: CallResult>(
        &self,
        ty: &str,
        owner_args: &[Ty],
        name: &str,
        args: &[Ty],
    ) -> Result<AsyncFunc<A, R>> {
        Ok(self
            .inner
            .bind_async_associated_function(ty, owner_args, name, args)?)
    }

    /// Inspect a public function with no type arguments.
    pub fn function_metadata(&self, path: &str) -> RustResult<FunctionMetadata, PublicPathError> {
        self.inner.function_metadata(path)
    }

    /// Inspect a function exported for this exact set of type arguments.
    pub fn function_metadata_with_types(
        &self,
        path: &str,
        args: &[Ty],
    ) -> RustResult<FunctionMetadata, PublicPathError> {
        self.inner.function_metadata_with_types(path, args)
    }

    /// Inspect a linked public type.
    pub fn public_type(
        &self,
        path: &str,
        args: &[Ty],
    ) -> RustResult<TypeMetadata, TypeMetadataError> {
        self.inner.public_type(path, args)
    }

    /// Infer the public struct layout from the factory's verified return type.
    pub fn bind_struct<A: CallParameters>(&self, function: &str) -> Result<StructFunc<A>> {
        Ok(self.inner.bind_struct(function)?)
    }

    /// Require a factory to return this exact public struct application.
    pub fn bind_struct_as<A: CallParameters>(
        &self,
        function: &str,
        ty: &str,
        args: &[Ty],
    ) -> Result<StructFunc<A>> {
        Ok(self.inner.bind_struct_as(function, ty, args)?)
    }

    /// Resolve a typed public field on a type without arguments.
    pub fn bind_struct_field<T: ValueType>(&self, ty: &str, field: &str) -> Result<StructField<T>> {
        self.bind_struct_field_with_types(ty, &[], field)
    }

    /// Resolve a typed public field on a linked type application.
    pub fn bind_struct_field_with_types<T: ValueType>(
        &self,
        path: &str,
        args: &[Ty],
        field: &str,
    ) -> Result<StructField<T>> {
        Ok(self.inner.bind_struct_field(path, args, field)?)
    }
}
