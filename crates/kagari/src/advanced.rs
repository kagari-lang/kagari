//! Explicit resource policies, source tooling and Runtime integration.
//!
//! Custom snapshot collections may use built-in keys. Even a snapshot
//! with ordinary ordering and hashing cannot opt into the sealed key set.
//!
//! ```compile_fail,E0277
//! use kagari::advanced::{SharedKey, Snapshot};
//!
//! #[derive(Eq, PartialEq, Ord, PartialOrd, Hash)]
//! struct Id(u32);
//!
//! // SAFETY: Id owns just an immutable integer.
//! unsafe impl Snapshot for Id {}
//!
//! impl SharedKey for Id {}
//! ```

pub use crate::program::reload::PreparedUpdate;
pub use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, MAX_IDENTITY_PATH_BYTES, MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity,
        definition::DefinitionId,
    },
};
pub use kagari_runtime::compact::{
    AsyncStructMethod, BindError, BorrowRoot, CallParameters, CallResult, CompactProviders,
    ConversionLimits, ConversionStage, Declared, FunctionMetadata, FutureRoot, Host, HostCtx,
    HostDeclaration, HostError, HostFn, HostOutput, HostSchema, InherentBindError, InstallError,
    LinkError, Managed, ManagedOutput, NativeRoot, Outcome, ReflectionAccessError, SharedHost,
    SnapshotRoot, StringRoot, StructBindError, StructField, StructFieldBindError, StructFunc,
    StructMethod, StructRoot, TaskScopeRoot, TypeMetadata, TypeMetadataError, UniqueHost, Watchdog,
};
pub use kagari_runtime::compact::{DynamicHostField, DynamicHostMethod};
#[cfg(feature = "debugger")]
pub use kagari_runtime::debugger::{
    Breakpoint, BreakpointRule, BreakpointTarget, DebugBodyLifetime, DebugCommand, DebugEndpoint,
    DebugError, DebugEvent, DebugSites, DebugSources, DebugState, DebugThread, EditValue,
    HitCondition, InspectHandle, InspectPolicy, InspectQuery, InspectReply, Page, SiteSource,
    SourceBreakpoint, StopId, StopReason, ThreadId, ThreadKind, ThreadState,
};
pub use kagari_runtime::native::provider::BoxFuture;
pub use kagari_runtime::native::shared::{
    Snapshot,
    collections::{
        SharedKey,
        sources::{ListView, MapView, SetView, SharedListSource, SharedMapSource, SharedSetSource},
    },
};

#[cfg(feature = "source")]
pub use crate::engine::{
    packages::PackageBuildSet,
    source::{ArtifactOptions, SourceSession},
};

#[cfg(feature = "std-json")]
pub use kagari_stdlib::portable::JsonLimits;

#[cfg(all(feature = "aot-load", not(target_family = "wasm")))]
pub use crate::aot::{AotBundle, AotError, AotPolicy};

pub use kagari_runtime::compact::jit::BackendCounts;
pub use kagari_types::ty::Ty;

/// Source acquisition for disk and in-memory projects.
#[cfg(feature = "source")]
pub mod package {
    pub use kagari_package::{
        error::PackageError,
        host::HostSourcePackage,
        identity::PackageFamily,
        modules::VirtualSources,
        project::{ProjectInputs, ProjectOptions},
        snapshot::ProgramInputs,
    };
}
