//! Host-facing SDK with independent source and native compilation features.
//!
//! Disable default features for artifact-only loading and interpreter execution.
//! `source` adds analysis and artifact emission. `native` adds trusted backend
//! integration for verified Compact products. Defaults enable both. The optional
//! `jit` feature adds Cranelift execution of eligible Compact bodies without source
//! support. Browser products use the interpreter and do not support JIT or AOT loading.
#[cfg(all(target_family = "wasm", feature = "aot-load"))]
compile_error!("Kagari AOT dynamic-library loading/building is unsupported on WASM targets");
#[cfg(all(target_family = "wasm", feature = "jit"))]
compile_error!("Kagari JIT execution is unsupported on WASM targets");

#[cfg(all(feature = "aot-load", not(target_family = "wasm")))]
pub mod aot;
#[cfg(feature = "source")]
pub mod declaration_export;
pub mod engine;
pub mod error;
pub mod program;

pub mod module;
pub use module::{ModuleBuilder, NativeBundle, NativeModule};
#[cfg(feature = "derive")]
#[doc(hidden)]
pub mod __private;
pub mod advanced;
mod failure;
pub mod prelude;

#[cfg(feature = "source")]
pub use engine::packages::PackageInput;
pub use engine::{
    builder::{Engine, EngineBuilder},
    input::ArtifactInput,
};
pub use failure::{Error, Result};
pub use kagari_bytecode::artifact::{ArtifactKind, PackageBytes};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
pub use kagari_runtime::compact::jit::JitMode;
pub use kagari_runtime::compact::{DynamicCompletion, DynamicTask};
pub use kagari_runtime::compact::{DynamicHostRoot, DynamicHostTypeId, DynamicRegisteredHost};
pub use kagari_runtime::{
    compact::{
        ArrayElement, ArrayRoot, AsyncFunc, CallbackRoot, Completion, DriveStatus, EntryValue,
        ExecutionError, Func, HostPackage, HostRoot, NativeCtx, NativeFault, NativeRef,
        RegisteredHost, Root, Runtime, RuntimeLimits, ScopedFunc, Task, TypedFunc, ValType, Value,
    },
    error::RuntimeErrorKind,
    native::{
        provider::ActorData,
        shared::{
            Shared,
            collections::{SharedList, SharedMap, SharedSet},
        },
    },
};
pub use program::Program;

#[cfg(feature = "derive")]
pub use kagari_derive::{HostType, KagariType, KagariValue, NativeData, NativeType, SharedType};

#[cfg(all(feature = "derive", feature = "serde"))]
pub use kagari_derive::KagariSchema;

#[cfg(feature = "std-modules")]
pub use kagari_stdlib::selection::StdModule;

#[cfg(feature = "std-log")]
pub use kagari_stdlib::log;

#[cfg(feature = "source")]
use crate::error::EmbeddingError;

#[cfg(feature = "source")]
use std::result::Result as RustResult;

#[cfg(feature = "source")]
pub type CompileResult<T> = RustResult<T, EmbeddingError>;
