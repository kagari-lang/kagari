//! Execution on the verified compact product, without legacy fallback.

pub(crate) mod aggregate;
mod arrays;
pub(crate) mod async_failure;
pub(crate) mod backtrace;
mod call;
mod closures;
pub(crate) mod conversion;
pub(crate) mod debug;
pub(super) mod dispatch;
pub(crate) mod driver;
mod frame;
pub(crate) mod futures;
mod hashing;
mod host;
#[cfg(feature = "debugger")]
pub(crate) mod inspect;
mod interfaces;
mod jit;
pub(crate) mod native;
mod parking;
pub(super) mod publication;
mod reentry;
mod roots;
mod scratch;
mod segments;
pub(crate) mod statics;
mod strings;
mod text;
#[cfg(all(feature = "wasm-backend", target_arch = "wasm32"))]
pub(crate) mod wasm;
pub(crate) mod watchdog;

#[cfg(test)]
mod tests;

#[cfg(all(feature = "wasm-backend", target_arch = "wasm32"))]
use self::wasm::State as WasmState;
use std::{
    any::Any,
    fmt, iter,
    ops::ControlFlow,
    sync::{Arc, OnceLock},
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::ResultSlot;
#[cfg(test)]
use kagari_bytecode::{program::Origin, word::Opcode};
use kagari_exec::{
    abi::{
        native_call::EXECUTION_CANCELLATION,
        representation::{SlotBank, valid_scalar_bits},
    },
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
};
use kagari_types::{
    scalar::{BuiltinType, error::ScalarError},
    ty::{Ty, TyKind},
};
use thiserror::Error;

use self::{
    async_failure::TaskFailure,
    conversion::types::ConversionLimits,
    futures::PendingAwait,
    jit::{ActorNative, NativeActivation},
    publication::SharedProgram,
    roots::{PollRoots, RootSite},
    scratch::{Loan, Scratch},
    statics::{StaticCells, StaticFailure, abandoned_initializer, initializer_failure},
};
use super::{
    api::runtime::{diagnostics::ConversionStage, dynamic::ValType},
    code::{
        BodyIndex, ExecPc, NamedEntry, PreparedFunc, Resolved, Revision, Selection,
        reflection::EntryType,
        symbols::{ErrorSource, MethodSymbols},
    },
    compact::jit::{BackendCounts, tier::NativeView},
    heap::{GcError, GcHeap, GcSlot, roots::Root},
    host::{HostAccess, HostFault, HostStore},
    native::binding::NativeFault,
};
#[cfg(feature = "debugger")]
use crate::debugger::{DebugController, DebugEndpoint, DebugSources, InspectPolicy};

/// Per-actor stack and managed heap limits.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeLimits {
    /// Maximum committed bytes for VM frames, value banks and cleanup storage.
    pub max_stack_bytes: usize,
    /// Live managed object bytes, not Rust payload allocations or process RSS.
    pub max_heap_bytes: usize,
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self {
            max_stack_bytes: 8 * 1024 * 1024,
            max_heap_bytes: usize::MAX,
        }
    }
}

#[derive(Debug, Clone, Error)]
pub(super) enum Fault {
    #[error("compact execution cancelled")]
    Cancelled,

    #[error("compact stack budget exceeded")]
    StackOverflow,

    #[error("compact stack allocation failed")]
    AllocationFailure,

    #[error("Native/Rust stack admission exhausted")]
    NativeStackOverflow,

    #[error("integer overflow")]
    Overflow,

    #[error(transparent)]
    Numeric(ScalarError),

    #[error("clamp requires ordered bounds with min <= max")]
    InvalidClampBounds,

    #[error("script panic: {0}")]
    ScriptPanic(Arc<str>),

    #[error("assertion failed: {0}")]
    AssertionFailed(Arc<str>),

    #[error("wrong variant: {0}")]
    WrongVariant(Arc<str>),

    #[error("compact trap")]
    Trap,

    #[error("enum payload expected variant {expected}, found {actual}")]
    WrongEnumVariant { expected: u16, actual: u16 },

    #[error("object does not match the linked aggregate layout")]
    InvalidAggregateLayout,

    #[error("cycle in owned record conversion")]
    ConversionCycle,

    #[error("record string byte limit exceeded")]
    ConversionStringLimit,

    #[error("duplicate record aggregate member")]
    RecordDuplicateMember,

    #[error("duplicate map key")]
    ConversionDuplicateKey,

    #[error("duplicate set element")]
    ConversionDuplicateElement,

    #[error("missing record aggregate member")]
    RecordMissingMember,

    #[error("record {member}: {cause}")]
    ConversionMember {
        member: conversion::ConversionMember,
        #[source]
        cause: Box<Fault>,
    },

    #[cfg(feature = "serde")]
    #[error("Serde record conversion: {0}")]
    ConversionError(String),

    #[error("array index out of bounds")]
    ArrayIndexOutOfBounds,

    #[error("repeated array length exceeds the compact layout limit")]
    ArrayTooLong,

    #[error("UTF-8 length exceeds the string layout limit")]
    StringTooLong,

    #[error(
        "String slice {start}..{end} requires ordered byte offsets within bounds and on UTF-8 boundaries"
    )]
    StringSliceOutOfBounds { start: u64, end: u64 },

    #[error("String display exceeds the one MiB formatting limit")]
    StringFormatLimit,

    #[error("expected {expected} arguments, got {actual}")]
    ArgumentCountMismatch { expected: usize, actual: usize },

    #[error("argument {index}: expected {expected:?}, got {actual:?}")]
    ArgumentTypeMismatch {
        index: usize,
        expected: ValType,
        actual: ValType,
    },

    #[error("{stage:?} conversion: {cause}")]
    Conversion {
        stage: ConversionStage,
        #[source]
        cause: Box<Fault>,
    },

    #[error("the selected function is absent from this actor's publication lineage")]
    InvalidHandle,

    #[error("invalid compact entry or arguments")]
    InvalidEntry,

    #[error("the required AOT entry cannot run on the interpreter-only scheduler")]
    RequiredAotSchedulerEntry,

    #[error("invalid callable or closure signature")]
    InvalidCallable,

    #[error("interface box does not match the linked call contract")]
    InvalidInterface,

    #[error(transparent)]
    Heap(#[from] GcError),

    #[error("compact image does not match the publication base")]
    StaleImage,

    #[error("pending result requires an installed type with no actor-local fields")]
    InvalidCompletion,

    #[error("Future is already claimed")]
    FutureClaimed,

    #[error("Task wait would form a dependency cycle")]
    TaskWaitCycle,

    #[error("Task dependency terminated: {0}")]
    TaskDependency(#[source] Box<TaskFailure>),

    #[error("{}", .0.fault)]
    PairBranch(Box<ExecutionError>),

    #[error("compact execution cannot suspend at this boundary")]
    SuspensionUnavailable,

    #[error(transparent)]
    Host(#[from] HostFault),

    #[error(transparent)]
    Native(#[from] NativeFault),

    #[error("{}", .0.fault)]
    NativeCallback(Arc<ExecutionError>),

    #[error("initialization cycle at static slot {0}")]
    StaticCycle(u32),

    #[error("static slot {slot} failed initialization: {failure}")]
    StaticFailed {
        slot: u32,
        failure: Arc<StaticFailure>,
    },

    #[error("invalid value for static slot {0}")]
    InvalidStaticValue(u32),
}

impl Fault {
    pub(crate) fn chain(&self) -> impl Iterator<Item = &Self> {
        iter::successors(Some(self), |fault| match fault {
            Self::NativeCallback(error) => Some(&error.fault),
            Self::TaskDependency(error) => Some(&error.original.fault),
            Self::PairBranch(error) => Some(&error.fault),
            Self::ConversionMember { cause, .. } | Self::Conversion { cause, .. } => Some(cause),
            _ => None,
        })
    }

    pub(crate) fn original(&self) -> &Self {
        self.chain().last().expect("the chain includes this fault")
    }

    /// Only codec diagnostics may decorate an already recorded callback failure.
    fn conversion_callback(&self) -> Option<&Arc<ExecutionError>> {
        let mut fault = self;
        while let Self::Conversion { cause, .. } | Self::ConversionMember { cause, .. } = fault {
            fault = cause;
            if let Self::NativeCallback(error) = fault {
                return Some(error);
            }
        }
        None
    }
}

/// A Compact execution or actor-access failure, distinct from a returned `Err`.
#[derive(Debug, Clone, Error)]
#[error("{}", .fault)]
pub struct ExecutionError {
    pub(super) fault: Fault,
    pub(super) location: Option<Location>,
}

/// The exact Compact body and word PC selected for an execution failure.
#[derive(Debug, Clone)]
pub struct Location {
    pub(super) image_id: u64,
    pub(super) epoch: u64,
    pub(super) function: Arc<ConcreteFunctionIdentity>,
    pub(super) body: BodyIndex,
    pub(super) pc: usize,
    pub(super) tail_calls_elided: bool,
    #[cfg(test)]
    pub(super) origin: Option<Origin>,
    pub(super) source: Option<Box<ErrorSource>>,
    deferred: Option<Arc<DeferredSource>>,
}

// A spawn site or parked frame may be saved without a failure. Do not
// materialize its image or retain the drive's cancellation scope at capture.
struct DeferredSource {
    symbols: Arc<MethodSymbols>,
    source: OnceLock<Option<ErrorSource>>,
}

impl fmt::Debug for DeferredSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.source.fmt(f)
    }
}

impl Location {
    fn entry(lease: Resolved<'_>) -> Self {
        let body = lease.function();
        let pc = body.word_pc(body.entry_pc);
        Self::at(lease, pc, pc, false, None)
    }

    fn frame(lease: Resolved<'_>, frame: CallFrame) -> Self {
        let pc = lease.function().word_pc(frame.pc);
        Self::at(lease, pc, pc, frame.tail_calls_elided(), None)
    }

    pub(crate) fn resolved_source(&self) -> Option<&ErrorSource> {
        let Some(deferred) = &self.deferred else {
            return self.source.as_deref();
        };
        deferred
            .source
            .get_or_init(|| deferred.symbols.detached_source(self.pc))
            .as_ref()
    }

    fn at(
        lease: Resolved<'_>,
        pc: usize,
        origin_pc: usize,
        tail: bool,
        cancel: Option<&CancellationToken>,
    ) -> Self {
        let body = lease.function();
        let symbols = &body.symbols;
        let origin = match cancel {
            Some(cancel) => symbols.diagnostic_origin(origin_pc, cancel),
            None => symbols.origin(origin_pc),
        };
        Self {
            image_id: symbols.image.image_id,
            epoch: symbols.image.epoch,
            function: Arc::clone(&symbols.function),
            body: lease.body.local(),
            pc,
            tail_calls_elided: tail,
            #[cfg(test)]
            origin: origin.cloned(),
            source: origin
                .and_then(|origin| symbols.source(origin))
                .map(Box::new),
            deferred: (cancel.is_none() && symbols.image.lazy_diagnostics.is_some()).then(|| {
                Arc::new(DeferredSource {
                    symbols: Arc::clone(symbols),
                    source: OnceLock::new(),
                })
            }),
        }
    }
}

impl ExecutionError {
    fn at(fault: Fault, fallback: Option<Location>) -> Self {
        match fault {
            Fault::NativeCallback(error) => match Arc::try_unwrap(error) {
                Ok(error) => Self {
                    location: error.location.or(fallback),
                    fault: error.fault,
                },
                Err(error) => Self {
                    location: error.location.clone().or(fallback),
                    fault: Fault::NativeCallback(error),
                },
            },
            Fault::PairBranch(error) => Self {
                fault: error.fault,
                location: error.location.or(fallback),
            },
            Fault::TaskDependency(mut dependency) => {
                let location = dependency
                    .original
                    .location
                    .clone()
                    .or_else(|| fallback.clone());
                if let Some(site) = fallback {
                    dependency.awaiting_at(site);
                }
                Self {
                    location,
                    fault: Fault::TaskDependency(dependency),
                }
            }
            fault => Self {
                location: fault
                    .conversion_callback()
                    .and_then(|error| error.location.clone())
                    .or(fallback),
                fault,
            },
        }
    }
}

impl From<Fault> for ExecutionError {
    fn from(fault: Fault) -> Self {
        Self::at(fault, None)
    }
}

/// A reference may cross the entry boundary only through a root minted by
/// this VM after validating the object's semantic type.
#[derive(Clone)]
pub(super) struct TypedRoot {
    pub(super) ty: Ty,
    pub(super) root: Root,
}

impl TypedRoot {
    pub(super) fn ty(&self) -> &Ty {
        &self.ty
    }

    pub(super) fn root(&self) -> &Root {
        &self.root
    }
}

#[derive(Clone, Copy)]
pub(super) enum Argument<'a> {
    Unit,
    Scalar(u64),
    Ref(&'a TypedRoot),
}

#[derive(Clone)]
pub(super) enum Value {
    Unit,
    Scalar(u64),
    Ref(TypedRoot),
}

/// A rooted result can be an internal handoff, not a transfer to Rust.
#[derive(Clone, Copy)]
enum ResultOwner {
    Rust,
    Script,
}

/// A drive borrows this pair through all conversions, tasks and reentry.
struct ExecutionView {
    revision: Arc<Revision>,
    native: Option<NativeView>,
}

pub(super) struct Vm {
    // The heap can contain immutable literals leased by the active lineage.
    pub(super) heap: GcHeap,
    view: ExecutionView,
    shared: Option<Arc<SharedProgram>>,
    statics: StaticCells,
    dedicated: Option<Box<Scratch>>,
    host: Option<HostStore>,
    tasks: Option<Box<driver::TaskRuntime>>,
    native: ActorNative,
    #[cfg(feature = "debugger")]
    debugger: Option<Box<DebugController>>,
    observation: Option<BackendCounts>,
    limits: RuntimeLimits,
    pub(super) conversion_limits: ConversionLimits,
    // Drop after tasks so pending waits retire and task outcomes are
    // published before Rust state begins its own teardown.
    pub(super) actor_data: ActorData,
}

/// Rust-owned state independent of the script heap and optional Host store.
/// A drive borrows this slot, never a pointer retained in a parked frame.
#[derive(Default)]
pub(super) struct ActorData(
    Option<Box<dyn Any + Send>>,
    #[cfg(all(feature = "wasm-backend", target_arch = "wasm32"))] WasmState,
);

impl ActorData {
    pub(super) fn new<T: Any + Send>(value: T) -> Self {
        Self(
            Some(Box::new(value)),
            #[cfg(all(feature = "wasm-backend", target_arch = "wasm32"))]
            WasmState::default(),
        )
    }

    pub(super) fn get<T: Any + Send>(&self) -> Result<&T, NativeFault> {
        self.0
            .as_deref()
            .ok_or(NativeFault::Failed("actor has no data"))?
            .downcast_ref()
            .ok_or(NativeFault::Failed("actor data type mismatch"))
    }

    pub(super) fn get_mut<T: Any + Send>(&mut self) -> Result<&mut T, NativeFault> {
        self.0
            .as_deref_mut()
            .ok_or(NativeFault::Failed("actor has no data"))?
            .downcast_mut()
            .ok_or(NativeFault::Failed("actor data type mismatch"))
    }
}

impl Vm {
    #[cfg(feature = "debugger")]
    pub(crate) fn listen_debugger(&mut self, policy: InspectPolicy) -> DebugEndpoint {
        let (controller, endpoint) = DebugController::listen(policy);
        self.debugger = Some(controller);
        endpoint
    }

    #[cfg(feature = "debugger")]
    pub(crate) fn listen_debugger_with_sources(
        &mut self,
        policy: InspectPolicy,
        sources: impl DebugSources,
    ) -> DebugEndpoint {
        let (mut controller, endpoint) = DebugController::listen(policy);
        controller.set_sources(sources);
        self.debugger = Some(controller);
        endpoint
    }

    pub(super) fn actor(shared: Arc<SharedProgram>, limits: RuntimeLimits) -> Self {
        let active = shared.snapshot();
        let host = active.host_bindings().map(HostStore::new);
        Self {
            view: ExecutionView {
                revision: active,
                native: None,
            },
            shared: Some(shared),
            statics: StaticCells::default(),
            dedicated: None,
            #[cfg(feature = "debugger")]
            debugger: None,
            host,
            tasks: None,
            native: ActorNative::default(),
            observation: None,
            heap: GcHeap::with_limit(limits.max_heap_bytes),
            conversion_limits: ConversionLimits::default(),
            limits,
            actor_data: ActorData::default(),
        }
    }

    pub(super) fn dedicated(image: Arc<Revision>, limits: RuntimeLimits) -> Self {
        let host = image.host_bindings().map(HostStore::new);
        Self {
            view: ExecutionView {
                revision: image,
                native: None,
            },
            shared: None,
            statics: StaticCells::default(),
            dedicated: Some(Box::default()),
            #[cfg(feature = "debugger")]
            debugger: None,
            host,
            tasks: None,
            native: ActorNative::default(),
            observation: None,
            heap: GcHeap::with_limit(limits.max_heap_bytes),
            conversion_limits: ConversionLimits::default(),
            limits,
            actor_data: ActorData::default(),
        }
    }

    pub(super) fn run_named(
        &mut self,
        entry: &NamedEntry,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        let function = self.select_named(entry, cancel)?;
        self.run_current(function, arguments, cancel)
    }

    /// Pin the actor's call selection before touching fallible argument codecs.
    pub(super) fn select_named(
        &mut self,
        entry: &NamedEntry,
        cancel: &CancellationToken,
    ) -> Result<FunctionRef, Fault> {
        self.admit(cancel)?;
        self.view
            .revision
            .resolve_named(entry)
            .ok_or(Fault::InvalidHandle)
    }

    pub(super) fn admit(&mut self, cancel: &CancellationToken) -> Result<(), Fault> {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        self.adopt()
    }

    /// Select the verified artifact entry, not a name in the export namespace.
    fn select_entry(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(FunctionRef, EntryType), ExecutionError> {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        self.adopt()?;
        self.view
            .revision
            .entry_binding
            .clone()
            .ok_or_else(|| Fault::InvalidEntry.into())
    }

    pub(super) fn run_entry(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(EntryType, Value), ExecutionError> {
        let (function, ty) = self.select_entry(cancel)?;
        self.with_prepared(
            cancel,
            |image, _| {
                let (index, body) = image
                    .code
                    .direct_target(function)
                    .expect("linked entry slot");
                ControlFlow::Continue((body.frame_extent(false), 0, (index, body)))
            },
            |execution, (index, body)| {
                execution
                    .run_prepared(index, body, &[])
                    .map(|value| (ty, value))
                    .map_err(|mut error| {
                        if error.location.is_none() {
                            error.location =
                                Some(Location::entry(execution.image.code.resolved(index)));
                        }
                        error
                    })
            },
        )
    }

    #[cfg(test)]
    fn run(
        &mut self,
        function: FunctionRef,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        assert!(
            self.shared.is_none(),
            "bare slots require an exact dedicated image"
        );
        self.adopt()?;
        self.run_current(function, arguments, cancel)
    }

    fn adopt(&mut self) -> Result<(), Fault> {
        let next = self
            .shared
            .as_ref()
            .and_then(|shared| shared.changed(&self.view.revision));
        self.adopt_captured(next)
    }

    fn adopt_captured(&mut self, next: Option<Arc<Revision>>) -> Result<(), Fault> {
        if next.is_some() && self.heap.literal_collection_due() {
            // SAFETY: adoption precedes argument decoding or task dispatch.
            // Parked state, static cells and external handles are registered.
            unsafe { self.heap.collect(&[]) }?;
        }
        // First entry needs the static prefix even when the epoch matches.
        let image = next.as_ref().unwrap_or(&self.view.revision);
        self.statics.extend(&mut self.heap, image.static_count())?;
        if let Some(revision) = next {
            self.view = ExecutionView {
                revision,
                native: None,
            };
            #[cfg(feature = "debugger")]
            if let Some(controller) = &mut self.debugger {
                controller.adopt(&self.view.revision.code);
            }
        }
        if let Some(cache) = self.view.revision.compiled.backend() {
            cache.refresh(&mut self.view.native);
        }
        Ok(())
    }

    pub(super) fn run_current(
        &mut self,
        function: FunctionRef,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        self.with_prepared(
            cancel,
            |image, _| {
                let Some((index, body)) = image.code.direct_target(function) else {
                    return ControlFlow::Break(Err(Fault::InvalidEntry.into()));
                };
                ControlFlow::Continue((body.frame_extent(false), 0, (index, body)))
            },
            |execution, (index, body)| execution.run_prepared(index, body, arguments),
        )
    }

    fn with_execution<T>(
        &mut self,
        banks: [usize; 2],
        cancel: &CancellationToken,
        run: impl FnOnce(&mut Execution<'_>) -> T,
    ) -> T {
        self.with_prepared(
            cancel,
            |_, _| ControlFlow::Continue((banks, 0, ())),
            |execution, ()| run(execution),
        )
    }

    /// Size the scratch loan and borrow its entry from the same adopted image.
    fn with_prepared<'image, I, T>(
        &'image mut self,
        cancel: &CancellationToken,
        prepare: impl FnOnce(&'image Revision, &GcHeap) -> ControlFlow<T, ([usize; 2], usize, I)>,
        run: impl FnOnce(&mut Execution<'_>, I) -> T,
    ) -> T {
        let (banks, images, input) = match prepare(&self.view.revision, &self.heap) {
            ControlFlow::Continue(value) => value,
            ControlFlow::Break(result) => return result,
        };
        let mut loan;
        let scratch = if let Some(scratch) = &mut self.dedicated {
            if !scratch.reusable()
                || !scratch.fits_chain(self.limits.max_stack_bytes, banks, 1, images)
            {
                **scratch = Scratch::default();
            }
            scratch
        } else {
            loan = Loan::take_chain(self.limits.max_stack_bytes, banks, 1, images);
            loan.scratch()
        };
        let mut execution = Execution {
            actor_data: &mut self.actor_data,
            conversion_limits: self.conversion_limits,
            image: &self.view.revision,
            scratch,
            heap: &mut self.heap,
            statics: &mut self.statics,
            limits: self.limits,
            cancel,
            host: self.host.as_mut().map(HostStore::access),
            tasks: self.tasks.as_deref_mut(),
            native: self.native.begin(&self.view),
            #[cfg(feature = "debugger")]
            debugger: DebugController::active(&mut self.debugger),
            observation: self.observation.as_mut(),
            #[cfg(test)]
            before_instruction: None,
        };
        run(&mut execution, input)
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct CallFrame {
    body: BodyIndex,
    pc: ExecPc,
    ref_base: u32,
    scalar_base: u32,
    image: u32,
    destination: u32,
}

const _: () = assert!(size_of::<CallFrame>() == 24);

#[derive(Clone, Copy)]
enum FaultOrigin {
    Instruction,
    ForLoopBackEdge,
    /// The published frame is still at its call. The active image owns
    /// the scalar child's instruction until the execution boundary exits.
    PrivateScalar {
        body: BodyIndex,
        offset: u32,
        word: u32,
        tail: bool,
    },
}

const DESTINATION_BITS: u32 = 30;
// The verifier bounds result registers and the linker assigns static
// slots as u16. The flags above that common payload never index a bank.
const SLOT_MASK: u32 = u16::MAX as u32;
const TAIL_ELIDED_BIT: u32 = 1 << 29;
const GUARDED_BIT: u32 = 1 << 28;
// Only a published native activation uses physical scalar coordinates.
// This flag never participates in VM instruction selection.
const NATIVE_WINDOW: u32 = 1 << 22;

#[derive(Clone, Copy)]
enum ReturnTo {
    Caller(ResultSlot),
    Static(u32),
}

impl CallFrame {
    fn new(
        body: BodyIndex,
        entry_pc: ExecPc,
        image: u32,
        [refs, scalars]: [usize; 2],
        destination: ReturnTo,
    ) -> Result<Self, Fault> {
        let destination = match destination {
            ReturnTo::Caller(result) => Self::to_caller(result),
            ReturnTo::Static(slot) => {
                assert!(slot <= SLOT_MASK, "linked return destination");
                (3 << DESTINATION_BITS) | slot
            }
        };
        Ok(Self {
            body,
            pc: entry_pc,
            ref_base: u32::try_from(refs).map_err(|_| Fault::StackOverflow)?,
            scalar_base: u32::try_from(scalars).map_err(|_| Fault::StackOverflow)?,
            image,
            destination,
        })
    }

    /// The packed destination of a frame that returns to its caller's `result`.
    fn to_caller(result: ResultSlot) -> u32 {
        let (tag, slot) = match result {
            ResultSlot::Unit => (0, 0),
            ResultSlot::Scalar(slot) => (1, slot),
            ResultSlot::Ref(slot) => (2, slot),
        };
        assert!(slot <= SLOT_MASK, "linked return destination");
        (tag << DESTINATION_BITS) | slot
    }

    fn destination(self) -> ReturnTo {
        let slot = self.destination & SLOT_MASK;
        match self.destination >> DESTINATION_BITS {
            0 => ReturnTo::Caller(ResultSlot::Unit),
            1 => ReturnTo::Caller(ResultSlot::Scalar(slot)),
            2 => ReturnTo::Caller(ResultSlot::Ref(slot)),
            3 => ReturnTo::Static(slot),
            _ => unreachable!("packed return destination"),
        }
    }

    fn set_guarded(&mut self, guarded: bool) {
        if matches!(self.destination(), ReturnTo::Caller(_)) {
            if guarded {
                self.destination |= GUARDED_BIT;
            } else {
                self.destination &= !GUARDED_BIT;
            }
        }
    }

    fn native_window(self) -> bool {
        self.destination & NATIVE_WINDOW != 0
    }

    fn plain_caller_return(self) -> bool {
        self.destination >> DESTINATION_BITS != 3 && self.destination & GUARDED_BIT == 0
    }

    fn tail_calls_elided(self) -> bool {
        self.destination & TAIL_ELIDED_BIT != 0
    }

    fn bank_ends(self, body: &PreparedFunc) -> Result<[usize; 2], Fault> {
        self.checked_bank_ends(body).ok_or(Fault::StackOverflow)
    }

    fn checked_bank_ends(self, body: &PreparedFunc) -> Option<[usize; 2]> {
        let extent = body.frame_extent(self.native_window());
        Some([
            (self.ref_base as usize).checked_add(extent[0])?,
            (self.scalar_base as usize).checked_add(extent[1])?,
        ])
    }
}

#[cfg(test)]
type InstructionObserver<'a> = dyn FnMut(&mut GcHeap, &mut Scratch, CallFrame, Opcode) + 'a;

enum RunOutcome<T = Value> {
    Complete(T),
    Waiting(PendingAwait),
}

pub(crate) struct Execution<'a> {
    actor_data: &'a mut ActorData,
    image: &'a Revision,
    scratch: &'a mut Scratch,
    heap: &'a mut GcHeap,
    statics: &'a mut StaticCells,
    limits: RuntimeLimits,
    conversion_limits: ConversionLimits,
    cancel: &'a CancellationToken,
    host: Option<HostAccess<'a>>,
    tasks: Option<&'a mut driver::TaskRuntime>,
    // Synchronous entries and unobserved JIT scheduler drives carry this
    // capability through reentry. Only fresh synchronous frames may use it.
    native: Option<NativeActivation<'a>>,
    #[cfg(feature = "debugger")]
    debugger: Option<&'a mut DebugController>,
    observation: Option<&'a mut BackendCounts>,
    #[cfg(test)]
    before_instruction: Option<&'a mut InstructionObserver<'a>>,
}

impl Scratch {
    /// Check arity and reserve the entire frame before publishing either bank.
    fn reserve_entry(
        &mut self,
        limits: RuntimeLimits,
        index: BodyIndex,
        body: &PreparedFunc,
        retain: bool,
        arity: usize,
    ) -> Result<(CallFrame, [usize; 2]), Fault> {
        if body.signature.params.len() != arity
            || arity != body.ref_param_count + body.scalar_param_count
        {
            return Err(Fault::InvalidEntry);
        }
        let [rbase, sbase] = [self.refs.len(), self.scalars.len()];
        let frame = CallFrame::new(
            index,
            body.entry_pc,
            self.image_index(retain)?,
            [rbase, sbase],
            ReturnTo::Caller(ResultSlot::Unit),
        )?;
        let [refs, scalars] = frame.bank_ends(body)?;
        self.reserve(refs, scalars, retain, limits)?;
        Ok((frame, [refs, scalars]))
    }
}

impl<'a> Execution<'a> {
    #[cfg(test)]
    fn run(
        &mut self,
        function: FunctionRef,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        let (index, body) = self
            .image
            .code
            .direct_target(function)
            .ok_or(Fault::InvalidEntry)?;
        // Tests can drive the same Execution again. Production drops it on exit.
        let result = self.run_prepared(index, body, arguments);
        self.release_drive_guards();
        self.scratch.clear();
        result
    }

    fn run_prepared(
        &mut self,
        index: BodyIndex,
        body: &PreparedFunc,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        self.run_outer(index, Some(body), None, None, arguments)
    }

    fn run_outer(
        &mut self,
        index: BodyIndex,
        prepared: Option<&PreparedFunc>,
        retained: Option<Selection>,
        closure: Option<GcSlot>,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        debug_assert!(self.scratch.frames.is_empty());
        let mut fault_origin = FaultOrigin::Instruction;
        let result = self
            .enter_body(index, prepared, retained, closure, arguments)
            .and_then(|()| self.run_sync(0, &mut fault_origin, prepared))
            .and_then(|returned| self.finish(returned, ResultOwner::Rust));
        result.map_err(|fault| self.fail_drive(fault, fault_origin, None))
    }

    /// Finalize a failed outer call or task slice, never a nested reentry.
    fn fail_drive(
        &mut self,
        fault: Fault,
        origin: FaultOrigin,
        fallback: Option<Location>,
    ) -> ExecutionError {
        #[cfg(feature = "debugger")]
        self.debug_trap(&fault, 0);
        let error = ExecutionError::at(fault, self.location(origin).or(fallback));
        self.fail_initializers(|| initializer_failure(&error.fault, error.location.clone()));
        self.release_drive_guards();
        self.scratch.clear();
        // A single bank can exhaust the byte budget and starve a different
        // bank on the next drive, even after clearing all live frames.
        if matches!(error.fault.original(), Fault::StackOverflow) {
            *self.scratch = Scratch::default();
        }
        error
    }

    #[cfg(test)]
    fn enter(&mut self, function: FunctionRef, arguments: &[Argument<'_>]) -> Result<(), Fault> {
        debug_assert!(self.scratch.frames.is_empty());
        debug_assert!(self.scratch.refs.is_empty() && self.scratch.scalars.is_empty());
        let index = self.image.body_index(function).ok_or(Fault::InvalidEntry)?;
        self.enter_body(index, None, None, None, arguments)
    }

    fn enter_body(
        &mut self,
        index: BodyIndex,
        prepared: Option<&PreparedFunc>,
        retained: Option<Selection>,
        closure: Option<GcSlot>,
        arguments: &[Argument<'_>],
    ) -> Result<(), Fault> {
        self.heap.check_quarantine()?;
        #[cfg(all(feature = "wasm-backend", target_arch = "wasm32"))]
        self.check_wasm_depth()?;
        let image = self.image;

        let (index, body) = match &retained {
            Some(selection) => (selection.body.local(), selection.body.function()),
            None => (
                index,
                prepared
                    .or_else(|| image.code.body(index))
                    .ok_or(Fault::InvalidEntry)?,
            ),
        };
        let (frame, [refs, scalars]) = self.scratch.reserve_entry(
            self.limits,
            index,
            body,
            retained.is_some(),
            arguments.len(),
        )?;
        self.scratch.refs.resize(refs, GcSlot::NULL);
        self.scratch.scalars.expose(scalars);
        let mut r = frame.ref_base as usize;
        let mut s = frame.scalar_base as usize;
        if let Some(closure) = closure {
            // SAFETY: callable admission proved this is a live generated closure.
            // Its caller-owned slot remains rooted below the new frame.
            let (refs, scalars) =
                unsafe { (self.heap.refs(closure)?, self.heap.scalars(closure)?) };
            if body.closure_captures != Some([refs.len(), scalars.len()]) {
                return Err(Fault::InvalidCallable);
            }
            self.scratch.refs[r..r + refs.len()].copy_from_slice(refs);
            let (nr, ns) = body
                .stored_captures()
                .map_or((refs.len(), scalars.len()), |(prefix, at, inputs)| {
                    (prefix + inputs.len(), at)
                });
            self.scratch.scalars[s..s + ns].copy_from_slice(&scalars[..ns]);
            r += nr;
            s += ns;
        }
        self.write_arguments(&body.signature.params, arguments, [r, s])?;
        if let Some(lease) = retained {
            self.scratch.images.push(lease);
        }
        self.scratch.frames.push(frame);
        if let Some(receiver) = closure {
            self.materialize_captures(frame, receiver)?;
        }
        self.check_cancel()
    }

    fn write_arguments(
        &mut self,
        types: &[Ty],
        arguments: &[Argument<'_>],
        [mut r, mut s]: [usize; 2],
    ) -> Result<(), Fault> {
        if types.len() != arguments.len() {
            return Err(Fault::InvalidEntry);
        }
        for (arg, ty) in arguments.iter().zip(types) {
            match arg {
                Argument::Unit if matches!(ty.kind(), TyKind::Builtin(BuiltinType::Unit)) => {
                    self.scratch.scalars[s] = 0;
                    s += 1;
                }
                Argument::Ref(value)
                    if SlotBank::for_value(ty) == SlotBank::Ref && value.ty() == ty =>
                {
                    let slot = self.heap.root_slot(value.root())?;
                    self.validate_host_entry(slot, ty)?;
                    self.scratch.refs[r] = slot;
                    r += 1;
                }
                Argument::Scalar(bits) if valid_scalar(ty, *bits) => {
                    self.scratch.scalars[s] = *bits;
                    s += 1;
                }
                _ => return Err(Fault::InvalidEntry),
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn run_loop(&mut self, fault_origin: &mut FaultOrigin) -> Result<Value, Fault> {
        self.run_from(0, fault_origin, ResultOwner::Rust)
    }

    fn run_from(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
        owner: ResultOwner,
    ) -> Result<Value, Fault> {
        let returned = self.run_sync(floor, fault_origin, None)?;
        self.finish(returned, owner)
    }

    #[cfg(test)]
    fn drive_loop(&mut self, fault_origin: &mut FaultOrigin) -> Result<RunOutcome, Fault> {
        self.drive_task(fault_origin, None, true, ResultOwner::Rust)
    }

    fn in_static_initializer(&self) -> bool {
        self.scratch
            .frames
            .iter()
            .any(|frame| matches!(frame.destination(), ReturnTo::Static(_)))
    }

    fn resolved(&self, frame: CallFrame) -> Resolved<'_> {
        frame.resolve(&self.image.code, &self.scratch.images)
    }

    fn body(&self, frame: CallFrame) -> &PreparedFunc {
        self.resolved(frame).function()
    }

    /// Projected native callbacks supply word starts from the selected body.
    fn advance(&mut self, word: usize) {
        let frame = *self.scratch.frames.last().expect("active compact frame");
        self.publish_pc(self.body(frame).exec_pc(word));
    }

    #[inline]
    fn publish_pc(&mut self, pc: ExecPc) -> CallFrame {
        self.publish_site(pc, RootSite::All)
    }

    #[inline]
    fn publish_site(&mut self, pc: ExecPc, site: RootSite) -> CallFrame {
        let frame = self
            .scratch
            .frames
            .last_mut()
            .expect("active compact frame");
        frame.publish(pc, site);
        *frame
    }

    fn finish(&mut self, returned: Returned, owner: ResultOwner) -> Result<Value, Fault> {
        match returned {
            Returned::Unit => Ok(Value::Unit),
            Returned::Scalar(bits) => Ok(Value::Scalar(bits)),
            Returned::Ref(slot) => {
                let frame = *self.scratch.frames.last().expect("returning frame");
                let ty = &self.body(frame).signature.result;
                if matches!(owner, ResultOwner::Rust) {
                    self.validate_host_export(slot, ty)?;
                }
                let ty = ty.clone();
                // SAFETY: the return is live in the bank or leased by the
                // active lineage. There is no safepoint before registration.
                let root = unsafe { self.heap.root(slot) }?;
                Ok(Value::Ref(TypedRoot { ty, root }))
            }
        }
    }

    #[inline]
    fn check_cancel(&self) -> Result<(), Fault> {
        #[cfg(all(
            feature = "wasm-backend",
            feature = "cancellation",
            target_arch = "wasm32"
        ))]
        self.actor_data.1.sample(self.cancel);
        check_execution_cancel(self.cancel)
    }

    fn location(&self, fault_origin: FaultOrigin) -> Option<Location> {
        let frame = *self.scratch.frames.last()?;
        let image = self.resolved(frame);
        Some(match fault_origin {
            FaultOrigin::Instruction | FaultOrigin::ForLoopBackEdge => {
                let body = image.function();
                let pc = body.word_pc(frame.pc);
                let origin_pc = if matches!(fault_origin, FaultOrigin::ForLoopBackEdge) {
                    // The offset word carries the original JumpBack poll's origin.
                    body.record(frame.pc).next_pc(pc) - 1
                } else {
                    pc
                };
                Location::at(
                    image,
                    pc,
                    origin_pc,
                    frame.tail_calls_elided(),
                    Some(self.cancel),
                )
            }
            FaultOrigin::PrivateScalar {
                body,
                word,
                offset,
                tail,
            } => Location::at(
                self.image.code.resolved(body),
                word as usize,
                (word + offset) as usize,
                tail,
                Some(self.cancel),
            ),
        })
    }
}

impl Drop for Execution<'_> {
    fn drop(&mut self) {
        self.release_drive_guards();
        self.fail_initializers(abandoned_initializer);
        self.scratch.clear();
    }
}

/// Check pressure and admit an upcoming managed allocation or backing growth.
/// A zero estimate skips quota preflight, not the collector's pacing check.
///
/// # Safety
/// `roots` must cover all live execution edges and satisfy the heap's
/// collection contract at this safepoint.
pub(super) unsafe fn poll_heap(
    heap: &mut GcHeap,
    roots: &[GcSlot],
    upcoming_bytes: usize,
) -> Result<(), Fault> {
    // SAFETY: the caller supplied the complete initialized root set.
    unsafe { poll_with(heap, upcoming_bytes, PollRoots::published(roots)) }
}

/// # Safety
/// All live banks and suspended segments must stay published through every pass.
unsafe fn poll_with(
    heap: &mut GcHeap,
    upcoming_bytes: usize,
    roots: PollRoots<'_>,
) -> Result<(), Fault> {
    #[cfg(feature = "gc-stress")]
    let stress = heap.stress_collection_due(upcoming_bytes);
    #[cfg(not(feature = "gc-stress"))]
    let stress = false;
    if stress || heap.collection_due_for(upcoming_bytes) {
        #[cfg(feature = "gc-stats")]
        let start = heap.start_poll();
        let published = roots.prepare();
        #[cfg(feature = "gc-stats")]
        let prepared = start.elapsed();
        // SAFETY: the caller established that this is a valid safepoint.
        let result = unsafe { heap.collect_due(&published, upcoming_bytes) };
        #[cfg(feature = "gc-stats")]
        heap.record_poll(start, prepared);
        result?;
        #[cfg(feature = "gc-stress")]
        if stress && let Some(stress) = &mut heap.stress {
            stress.completed();
        }
    }
    if upcoming_bytes != 0 {
        heap.check_allocation(upcoming_bytes)?;
    }
    Ok(())
}

/// Automatic execution polling is optional; explicit token users and task
/// lifecycle checks remain independent of this build-time policy.
#[inline]
pub(crate) fn check_execution_cancel(cancel: &CancellationToken) -> Result<(), Fault> {
    if EXECUTION_CANCELLATION {
        cancel.check().map_err(|_| Fault::Cancelled)
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Returned {
    Unit,
    Scalar(u64),
    Ref(GcSlot),
}

const _: () = assert!(size_of::<Returned>() <= 4 * size_of::<u64>());

pub(super) fn valid_scalar(ty: &Ty, bits: u64) -> bool {
    matches!(ty.kind(), TyKind::Builtin(builtin) if valid_scalar_bits(*builtin, bits))
}
