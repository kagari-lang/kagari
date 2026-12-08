//! Source-free embedding and execution for verified Compact products.

pub use crate::{
    host::{HostError, HostType},
    kernel::{
        api::{
            engine::{
                Engine,
                registration::{HostPackage, InstallError},
            },
            program::{
                AsyncFunc, BindError, Program, ScopedFunc, SharedProgram, TypedFunc, Update,
            },
            runtime::{
                Outcome, Runtime, ScalarCompletion, StringCompletion, Task,
                entry::{EntryFailure, EntryOutcome, EntryTask, EntryValue},
            },
            value::{FutureRoot, Parameter, Parameters, StringRoot, TaskScopeRoot, ValueType},
        },
        bundled::CompactProviders,
        code::{LinkError, aot::AotAdmissionError},
        heap::error_origins::{ErrorFrame, ErrorSource, ErrorTrace},
        host::{HostFault, HostFieldBinding, HostSchema},
        native::binding::{
            Managed, ManagedOutput, MutableReceiver, NativeArray, NativeFault, NativeFn,
            NativeLinkFault, NativeLoanFn, NativeRef, PendingNative, SharedReceiver,
            storage::NativeStorageFault,
        },
        scalar::Scalar,
        vm::{
            ExecutionError, Limits, Location,
            driver::{DriveStatus, TaskScope},
            native::NativeCtx,
            watchdog::Watchdog,
        },
    },
    native::{
        managed::{ManagedType, NativeTarget},
        payload::data::NativeData,
    },
};

pub use crate::kernel::vm::debug::{
    DebugPoint, DebugSite, DebugTarget, Step, StepMode, WatchValue,
};

pub use crate::kernel::{
    api::value::{HostRoot, NativeRoot, RegisteredHost},
    native::binding::host::{Host, HostDeclaration, HostFn, HostOutput, SharedHost, UniqueHost},
    vm::native::host::HostCtx,
};

#[cfg(feature = "serde")]
pub use crate::kernel::vm::dto::serde::SerdeDto;

pub use crate::kernel::{
    api::{
        program::{StructBindError, StructFunc},
        runtime::reflection::{
            IndexedRoot, ReflectedRoot, StructField, StructFieldBindError, StructRoot,
        },
    },
    code::reflection::{FunctionMetadata, TypeMetadata, TypeMetadataError},
    vm::aggregate::ReflectionAccessError,
};

pub use crate::kernel::{
    api::value::DtoRoot,
    vm::dto::{
        derive::{DtoDefinition, DtoFieldType, DtoKind, DtoRegistration, DtoShape},
        named::{DtoReader, DtoRecord, DtoSchema, DtoWriter, NamedDto},
        types::{Dto, DtoDecode, DtoEncode, DtoLimits, DtoReference, DtoType},
    },
};

#[cfg(feature = "serde")]
pub use crate::kernel::vm::dto::derive::SerdeFieldType;

pub use crate::kernel::api::value::ArrayRoot;

pub use crate::kernel::{
    native::binding::{NativeEnum, NativeNominalSchema, NativeStruct},
    vm::native::enumeration::{NativeEnumField, NativeEnumVariant},
};

pub use crate::kernel::vm::async_failure::{AsyncBoundary, TaskCancellation};

pub use crate::kernel::vm::driver::{
    TaskOrigin,
    events::{TaskEvent, TaskFailureEvent},
};

pub use crate::kernel::vm::native::traced::typed::TracedNative;

pub use crate::kernel::api::program::inherent::{
    AsyncStructMethod, InherentBindError, StructMethod,
};

pub use crate::kernel::api::{
    program::interface::{AsyncInterfaceMethod, InterfaceFunc, InterfaceMethod},
    runtime::reflection::InterfaceRoot,
};

pub use crate::kernel::api::program::native_members::{
    NativeAssociatedFunction, NativeMemberBindError, NativeMemberSelector, NativeMethod,
};
