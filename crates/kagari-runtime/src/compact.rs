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
            Managed, ManagedOutput, MutableReceiver, NativeFault, NativeFn, NativeLinkFault,
            NativeLoanFn, NativeRef, SharedReceiver, storage::NativeStorageFault,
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
    api::{
        program::{StructBindError, StructFunc},
        runtime::reflection::{IndexedRoot, ReflectedRoot, StructRoot},
    },
    code::reflection::{FunctionMetadata, TypeMetadata, TypeMetadataError},
    vm::aggregate::ReflectionAccessError,
};
