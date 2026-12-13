//! Source-free embedding and execution for verified Compact products.

pub mod jit;

use crate::heap::storage::native::lanes::resize::RebuildLanes;

pub use crate::{
    api::{
        engine::{
            Engine,
            registration::{HostPackage, InstallError},
        },
        program::{AsyncFunc, BindError, Program, ScopedFunc, SharedProgram, TypedFunc, Update},
        runtime::{
            Outcome, Runtime, ScalarCompletion, StringCompletion, Task,
            entry::{EntryFailure, EntryOutcome, EntryTask, EntryValue},
        },
        value::{FutureRoot, Parameter, Parameters, StringRoot, TaskScopeRoot, ValueType},
    },
    code::{LinkError, aot::AotAdmissionError, symbols::ErrorSource},
    host::{HostError, HostFault, HostFieldBinding, HostSchema, HostType},
    native::{
        binding::{
            Managed, ManagedOutput, MutableReceiver, NativeArray, NativeFault, NativeFn,
            NativeLinkFault, NativeLoanFn, NativeRef, PendingNative, SharedReceiver,
            storage::NativeStorageFault, typed,
        },
        bundled::CompactProviders,
        managed::{ManagedType, NativeTarget},
        payload::NativeData,
    },
    scalar::Scalar,
    vm::{
        ExecutionError, Limits, Location,
        backtrace::{ErrorFrame, ErrorTrace},
        driver::{DriveStatus, TaskScope},
        native::NativeCtx,
        watchdog::Watchdog,
    },
};

pub use crate::{
    native::{
        binding::storage::GenericLane,
        generic::{GenericAdapter, GenericParam, GenericResult},
    },
    vm::native::generic::{
        GenericCtx, GenericOutput, GenericValue,
        borrowed::{BorrowedLane, LaneOutput},
        callbacks::GenericCallback,
        lanes::{BoundStorage, LaneScan},
        nominal::GenericVariant,
    },
};

/// Temporary access to one managed owner's original and staged scalar lanes.
/// This loan cannot allocate in the VM, collect, or call back into Kagari.
pub struct LaneRebuild<'a>(pub(crate) RebuildLanes<'a>);

pub use crate::vm::debug::{DebugPoint, DebugSite, DebugTarget, Step, StepMode, WatchValue};

pub use crate::{
    api::value::{HostRoot, NativeRoot, RegisteredHost},
    native::binding::host::{Host, HostDeclaration, HostFn, HostOutput, SharedHost, UniqueHost},
    vm::native::host::HostCtx,
};

#[cfg(feature = "serde")]
pub use crate::vm::dto::serde::SerdeDto;

pub use crate::{
    api::{
        program::{StructBindError, StructFunc},
        runtime::reflection::{
            IndexedRoot, ReflectedRoot, StructField, StructFieldBindError, StructRoot,
        },
    },
    code::reflection::{FunctionMetadata, TypeMetadata, TypeMetadataError},
    vm::aggregate::ReflectionAccessError,
};

pub use crate::{
    api::value::DtoRoot,
    vm::dto::{
        derive::{DtoDefinition, DtoFieldType, DtoKind, DtoRegistration, DtoShape},
        named::{DtoReader, DtoRecord, DtoSchema, DtoWriter, NamedDto},
        types::{Dto, DtoDecode, DtoEncode, DtoLimits, DtoReference, DtoType},
    },
};

#[cfg(feature = "serde")]
pub use crate::vm::dto::derive::SerdeFieldType;

pub use crate::api::value::ArrayRoot;

pub use crate::{
    native::binding::{NativeEnum, NativeNominalSchema, NativeStruct},
    vm::native::enumeration::{NativeEnumField, NativeEnumVariant},
};

pub use crate::vm::async_failure::{AsyncBoundary, TaskCancellation};

pub use crate::vm::driver::{
    TaskOrigin,
    events::{TaskEvent, TaskFailureEvent},
};

pub use crate::vm::native::traced::typed::TracedNative;

pub use crate::api::program::inherent::{AsyncStructMethod, InherentBindError, StructMethod};

pub use crate::api::{
    program::interface::{AsyncInterfaceMethod, InterfaceFunc, InterfaceMethod},
    runtime::reflection::InterfaceRoot,
};

pub use crate::api::program::native_members::{
    NativeAssociatedFunction, NativeMemberBindError, NativeMemberSelector, NativeMethod,
};
