//! Source-free embedding and execution for verified Compact products.

#[cfg(feature = "gc-stress")]
pub mod gc_stress;
pub mod jit;
pub mod patch;

pub use crate::{
    api::{
        engine::{
            Engine,
            registration::{HostPackage, InstallError},
        },
        program::{AsyncFunc, BindError, Program, ScopedFunc, SharedProgram, TypedFunc, Update},
        runtime::{
            Outcome, Runtime, Task,
            completion::Completion,
            conversion::{BorrowRoot, CallParameters, CallResult, Root, SnapshotRoot},
            diagnostics::ConversionStage,
            dynamic::{Func, ValType, Value},
            entry::{EntryFailure, EntryOutcome, EntryTask, EntryValue},
        },
        value::{
            CallbackRoot, FutureRoot, Parameter, Parameters, StringRoot, TaskScopeRoot, ValueType,
        },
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
        managed::{ManagedType, ModuleRelative, NativeIdentity, NativeTarget},
        payload::NativeData,
        shared::{SharedField, SharedType, Snapshot, projection::SnapshotFields},
    },
    scalar::{ArrayElement, Scalar},
    vm::{
        ExecutionError, Location, RuntimeLimits,
        backtrace::{ErrorFrame, ErrorTrace},
        driver::{DriveStatus, TaskScope},
        native::NativeCtx,
        watchdog::Watchdog,
    },
};

pub use crate::api::runtime::{completion::DynamicCompletion, dynamic::task::DynamicTask};
pub use crate::vm::debug::{DebugPoint, DebugSite, DebugTarget, Step, StepMode, WatchValue};

pub use crate::{
    api::runtime::dynamic::host::{DynamicHostRoot, DynamicHostTypeId, DynamicRegisteredHost},
    host::binding::DynamicHostField,
    native::binding::host::DynamicHostMethod,
};

pub use crate::{
    api::value::{Declared, HostRoot, NativeRoot, RegisteredHost},
    native::binding::host::{Host, HostDeclaration, HostFn, HostOutput, SharedHost, UniqueHost},
    vm::native::host::HostCtx,
};

#[cfg(feature = "serde")]
pub use crate::vm::conversion::serde::SerdeRecord;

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
    api::value::ValueRoot,
    vm::conversion::{
        derive::{
            RecordCarrier, RecordDefinition, RecordFieldType, RecordKind, RecordRegistration,
            RecordShape,
        },
        named::{NamedRecord, Record, RecordReader, RecordSchema, RecordWriter},
        types::{
            ConversionLimits, ConversionType, Converted, ValueDecode, ValueEncode, ValueReference,
        },
    },
};

#[cfg(feature = "serde")]
pub use crate::vm::conversion::derive::SerdeFieldType;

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
