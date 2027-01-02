//! Common embedding names. Use `kagari::Result` explicitly for SDK errors.
pub use crate::{
    ActorData, ArrayRoot, ArtifactInput, AsyncFunc, Completion, DriveStatus, Engine, EngineBuilder,
    Func, HostRoot, ModuleBuilder, NativeBundle, NativeCtx, NativeFault, NativeModule, NativeRef,
    Program, RegisteredHost, Root, Runtime, RuntimeLimits, ScopedFunc, Shared, SharedList,
    SharedMap, SharedSet, Task, TypedFunc, ValType, Value,
};

#[cfg(feature = "derive")]
pub use crate::{HostType, KagariType, KagariValue, NativeData, NativeType, SharedType};

#[cfg(all(feature = "derive", feature = "serde"))]
pub use crate::KagariSchema;

#[cfg(feature = "std-modules")]
pub use crate::StdModule;
