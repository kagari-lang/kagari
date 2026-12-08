//! Execution on the verified compact product, without legacy fallback.

pub(crate) mod aggregate;
mod aot;
mod arrays;
mod call;
mod closures;
mod control;
pub(crate) mod debug;
pub(crate) mod driver;
mod futures;
mod host;
mod interfaces;
pub(crate) mod native;
mod numeric;
mod parking;
pub(super) mod publication;
mod ranges;
mod reentry;
mod result;
mod scratch;
mod statics;
mod strings;
pub(crate) mod watchdog;

#[cfg(test)]
mod tests;

use std::{slice, sync::Arc};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    program::{Origin, SlotBank},
    word::{
        Opcode::{
            self, AddI32, AddI32Imm, AddI64, CallDirect, EqI32, Jump, JumpBack, JumpBackLong,
            JumpIfFalse, JumpIfFalseLong, JumpIfTrue, JumpIfTrueLong, JumpLong, LoadConst,
            LoadConstWide, LoadImmI, LtI32, LtI64, MoveRef, MoveScalar, MoveToOutRef,
            MoveToOutScalar, MulI32, MulI32Imm, Poll, ReturnRef, ReturnScalar, ReturnUnit, SubI32,
            SubI32Imm, SubI64, Trap,
        },
        ResultSlot,
    },
};
use kagari_exec::{
    decode_limits::MAX_INSTRUCTIONS, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
};
use kagari_types::{
    scalar::{BuiltinType, error::ScalarError},
    ty::{Ty, TyKind},
};
use thiserror::Error;

use self::{
    aggregate::TailAllocation,
    debug::DebugDispatch,
    futures::{Await, PendingAwait},
    interfaces::InterfaceDispatch,
    publication::{SharedProgram, Subscription},
    result::capture_source,
    scratch::{Loan, Scratch},
    statics::{StaticCells, StaticFailure, abandoned_initializer, initializer_failure},
};
use super::{
    code::{
        BodyIndex, ClosureTarget, CodeLease, NamedEntry, PreparedFunc, ProgramImage,
        aggregate::AggregateSite,
    },
    heap::{GcError, GcHeap, GcSlot, error_origins::ErrorSource, roots::Root},
    host::{HostAccess, HostFault, HostStore},
    native::binding::NativeFault,
};

/// Per-actor stack and managed heap limits.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Maximum number of live execution frames.
    pub frames: usize,
    /// Maximum bytes of execution stack storage.
    pub bytes: usize,
    /// Live managed object bytes, not Rust payload allocations or process RSS.
    pub max_heap_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            frames: 4096,
            bytes: 8 * 1024 * 1024,
            max_heap_bytes: usize::MAX,
        }
    }
}

#[derive(Debug, Error)]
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

    #[error("compact trap")]
    Trap,

    #[error("enum payload expected variant {expected}, found {actual}")]
    WrongEnumVariant { expected: u16, actual: u16 },

    #[error("object does not match the linked aggregate layout")]
    InvalidAggregateLayout,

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

    #[error("invalid compact entry or arguments")]
    InvalidEntry,

    #[error("no AOT entry is mounted on the selected Compact image")]
    AotUnavailable,

    #[error("Compact AOT protocol error: {0}")]
    AotProtocol(&'static str),

    #[error("invalid callable or closure signature")]
    InvalidCallable,

    #[error("interface box does not match the linked call contract")]
    InvalidInterface,

    #[error(transparent)]
    Heap(#[from] GcError),

    #[error("compact image does not match the publication base")]
    StaleImage,

    #[error("Future is already claimed")]
    FutureClaimed,

    #[error("Task wait would form a dependency cycle")]
    TaskWaitCycle,

    #[error("Task dependency terminated: {}", .0.fault)]
    TaskDependency(#[source] Arc<ExecutionError>),

    #[error("{}", .0.fault)]
    PairBranch(Box<ExecutionError>),

    #[error("compact execution cannot suspend at this boundary")]
    SuspensionUnavailable,

    #[error("direct Host capabilities cannot enter ordinary script storage")]
    HostStorage,

    #[error(transparent)]
    Host(#[from] HostFault),

    #[error(transparent)]
    Native(#[from] NativeFault),

    #[error("{}", .0.fault)]
    NativeCallback(Box<ExecutionError>),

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

/// A Compact execution or actor-access failure, distinct from a returned `Err`.
#[derive(Debug, Error)]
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
    pub(super) origin: Option<Origin>,
    pub(super) source: Option<Box<ErrorSource>>,
}

impl Location {
    fn entry(lease: &CodeLease, index: BodyIndex) -> Self {
        let pc = lease.body(index).expect("selected entry body").entry_pc as usize;
        Self::at(lease, index, pc, pc, false)
    }

    fn frame(lease: &CodeLease, frame: CallFrame) -> Self {
        let pc = frame.word_pc();
        Self::at(lease, frame.body, pc, pc, frame.tail_calls_elided())
    }

    fn at(lease: &CodeLease, index: BodyIndex, pc: usize, origin_pc: usize, tail: bool) -> Self {
        let body = lease.body(index).expect("selected compact body");
        let origin = body.origin(origin_pc);
        Self {
            image_id: lease.image_id(),
            epoch: lease.epoch(),
            function: body.identity.clone(),
            body: index,
            pc,
            tail_calls_elided: tail,
            origin: origin.cloned(),
            source: capture_source(lease, origin).map(Box::new),
        }
    }
}

impl ExecutionError {
    fn at(fault: Fault, fallback: Option<Location>) -> Self {
        match fault {
            Fault::NativeCallback(error) | Fault::PairBranch(error) => Self {
                fault: error.fault,
                location: error.location.or(fallback),
            },
            Fault::TaskDependency(ref cause) => Self {
                location: cause.location.clone().or(fallback),
                fault,
            },
            fault => Self {
                fault,
                location: fallback,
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

#[derive(Clone, Copy)]
enum EntryArguments<'a> {
    Ingress(&'a [Argument<'a>]),
    /// Verified carriers copied by the provider, not loans into the heap or
    /// running banks. The source values own the slots until entry copies them.
    Selected {
        refs: &'a [GcSlot],
        scalars: &'a [u64],
    },
}

impl EntryArguments<'_> {
    fn len(self) -> usize {
        match self {
            Self::Ingress(arguments) => arguments.len(),
            Self::Selected { refs, scalars } => refs.len() + scalars.len(),
        }
    }
}

pub(super) enum Value {
    Unit,
    Scalar(u64),
    Ref(TypedRoot),
}

pub(super) struct Vm {
    // The heap can contain immutable literals leased by the active lineage.
    pub(super) heap: GcHeap,
    active: Arc<ProgramImage>,
    subscription: Option<Subscription>,
    statics: StaticCells,
    dedicated: Option<Box<Scratch>>,
    host: Option<HostStore>,
    tasks: Option<Box<driver::TaskRuntime>>,
    limits: Limits,
}

impl Vm {
    pub(super) fn actor(shared: Arc<SharedProgram>, limits: Limits) -> Self {
        let (active, subscription) = shared.subscribe();
        let host = active.host_bindings().map(HostStore::new);
        Self {
            active,
            subscription: Some(subscription),
            statics: StaticCells::default(),
            dedicated: None,
            host,
            tasks: None,
            heap: GcHeap::with_limit(limits.max_heap_bytes),
            limits,
        }
    }

    pub(super) fn dedicated(image: Arc<ProgramImage>, limits: Limits) -> Self {
        let host = image.host_bindings().map(HostStore::new);
        Self {
            active: image,
            subscription: None,
            statics: StaticCells::default(),
            dedicated: Some(Box::default()),
            host,
            tasks: None,
            heap: GcHeap::with_limit(limits.max_heap_bytes),
            limits,
        }
    }

    pub(super) fn run_named(
        &mut self,
        entry: &NamedEntry,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        self.adopt()?;
        let function = self
            .active
            .resolve_named(entry)
            .ok_or(Fault::InvalidEntry)?;
        self.run_current(function, arguments, cancel)
    }

    /// Select the verified artifact entry, not a name in the export namespace.
    fn select_entry(&mut self, cancel: &CancellationToken) -> Result<FunctionRef, ExecutionError> {
        cancel.check().map_err(|_| Fault::Cancelled)?;
        self.adopt()?;
        self.active
            .entry()
            .ok_or_else(|| Fault::InvalidEntry.into())
    }

    pub(super) fn run_entry(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<(Ty, Value), ExecutionError> {
        let function = self.select_entry(cancel)?;
        let index = self.active.body_index(function).expect("linked entry slot");
        let ty = self
            .active
            .code
            .body(index)
            .expect("linked entry body")
            .signature
            .result
            .clone();
        self.run_current(function, &[], cancel)
            .map(|value| (ty, value))
            .map_err(|mut error| {
                if error.location.is_none() {
                    error.location = Some(Location::entry(&self.active.code, index));
                }
                error
            })
    }

    #[cfg(test)]
    fn run(
        &mut self,
        function: FunctionRef,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        assert!(
            self.subscription.is_none(),
            "bare slots require an exact dedicated image"
        );
        self.adopt()?;
        self.run_current(function, arguments, cancel)
    }

    fn adopt(&mut self) -> Result<(), Fault> {
        if let Some(subscription) = &mut self.subscription {
            self.active = subscription.advance(&self.active, &mut self.statics, &mut self.heap)?;
        } else {
            self.statics.install_initial(&mut self.heap, &self.active)?;
        }
        Ok(())
    }

    fn run_current(
        &mut self,
        function: FunctionRef,
        arguments: &[Argument<'_>],
        cancel: &CancellationToken,
    ) -> Result<Value, ExecutionError> {
        let body = self.active.function(function).ok_or(Fault::InvalidEntry)?;
        let banks = [
            body.total_refs + body.max_out_refs,
            body.total_scalars + body.max_out_scalars,
        ];
        self.with_execution(banks, cancel, |execution| {
            execution.run(function, arguments)
        })
    }

    fn with_execution<T>(
        &mut self,
        banks: [usize; 2],
        cancel: &CancellationToken,
        run: impl FnOnce(&mut Execution<'_>) -> T,
    ) -> T {
        let mut loan;
        let scratch = if let Some(scratch) = &mut self.dedicated {
            if !scratch.reusable() || !scratch.fits_entry(self.limits.bytes, banks) {
                **scratch = Scratch::default();
            }
            scratch
        } else {
            loan = Loan::take(self.limits.bytes, banks);
            loan.scratch()
        };
        let mut execution = Execution {
            image: &self.active,
            scratch,
            heap: &mut self.heap,
            statics: &mut self.statics,
            limits: self.limits,
            cancel,
            host: self.host.as_mut().map(HostStore::access),
            tasks: self.tasks.as_deref_mut(),
            #[cfg(test)]
            before_instruction: None,
        };
        run(&mut execution)
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct CallFrame {
    body: BodyIndex,
    pc: u32,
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
}

const DESTINATION_BITS: u32 = 30;
const DESTINATION_MASK: u32 = (1 << DESTINATION_BITS) - 1;
// Caller result registers are wire u16. Static slots have their own tag and
// use the full payload; they cannot be the destination of a reused frame.
const TAIL_ELIDED_BIT: u32 = 1 << 29;

#[derive(Clone, Copy)]
enum ReturnTo {
    Caller(ResultSlot),
    Static(u32),
}

impl CallFrame {
    fn new(
        body: BodyIndex,
        entry_pc: u32,
        image: u32,
        [refs, scalars]: [usize; 2],
        destination: ReturnTo,
    ) -> Result<Self, Fault> {
        let (tag, slot) = match destination {
            ReturnTo::Caller(ResultSlot::Unit) => (0, 0),
            ReturnTo::Caller(ResultSlot::Scalar(slot)) => (1, slot),
            ReturnTo::Caller(ResultSlot::Ref(slot)) => (2, slot),
            ReturnTo::Static(slot) => (3, slot),
        };
        assert!(
            slot <= DESTINATION_MASK && (tag == 3 || slot < TAIL_ELIDED_BIT),
            "linked return destination"
        );
        Ok(Self {
            body,
            pc: entry_pc,
            ref_base: u32::try_from(refs).map_err(|_| Fault::StackOverflow)?,
            scalar_base: u32::try_from(scalars).map_err(|_| Fault::StackOverflow)?,
            image,
            destination: (tag << DESTINATION_BITS) | slot,
        })
    }

    fn word_pc(self) -> usize {
        self.pc as usize
    }

    fn destination(self) -> ReturnTo {
        let slot = self.destination & DESTINATION_MASK;
        match self.destination >> DESTINATION_BITS {
            0 => ReturnTo::Caller(ResultSlot::Unit),
            1 => ReturnTo::Caller(ResultSlot::Scalar(slot & !TAIL_ELIDED_BIT)),
            2 => ReturnTo::Caller(ResultSlot::Ref(slot & !TAIL_ELIDED_BIT)),
            3 => ReturnTo::Static(slot),
            _ => unreachable!("packed return destination"),
        }
    }

    fn tail_calls_elided(self) -> bool {
        self.destination >> DESTINATION_BITS != 3 && self.destination & TAIL_ELIDED_BIT != 0
    }

    fn bank_ends(self, body: &PreparedFunc) -> Result<[usize; 2], Fault> {
        let end = |base: u32, locals: usize, outgoing: usize| {
            (base as usize)
                .checked_add(locals)
                .and_then(|end| end.checked_add(outgoing))
                .ok_or(Fault::StackOverflow)
        };
        Ok([
            end(self.ref_base, body.total_refs, body.max_out_refs)?,
            end(self.scalar_base, body.total_scalars, body.max_out_scalars)?,
        ])
    }
}

#[cfg(test)]
type InstructionObserver<'a> = dyn FnMut(&mut GcHeap, &mut Scratch, CallFrame, Opcode) + 'a;

enum RunOutcome {
    Complete(Value),
    Waiting(PendingAwait),
    Yielded,
}

struct Execution<'a> {
    image: &'a Arc<ProgramImage>,
    scratch: &'a mut Scratch,
    heap: &'a mut GcHeap,
    statics: &'a mut StaticCells,
    limits: Limits,
    cancel: &'a CancellationToken,
    host: Option<HostAccess<'a>>,
    tasks: Option<&'a mut driver::TaskRuntime>,
    #[cfg(test)]
    before_instruction: Option<&'a mut InstructionObserver<'a>>,
}

impl<'a> Execution<'a> {
    fn run(
        &mut self,
        function: FunctionRef,
        arguments: &[Argument<'_>],
    ) -> Result<Value, ExecutionError> {
        let mut fault_origin = FaultOrigin::Instruction;
        let result = self
            .enter(function, arguments)
            .and_then(|()| self.run_loop(&mut fault_origin));
        let result = result.map_err(|fault| {
            let error = ExecutionError::at(fault, self.location(fault_origin));
            self.fail_initializers(|| initializer_failure(&error.fault, error.location.clone()));
            error
        });
        // There are no script handlers in this slice: every exit releases both
        // top-level banks, after capturing the fault location or rooting the result.
        self.scratch.clear();
        result
    }

    fn enter(&mut self, function: FunctionRef, arguments: &[Argument<'_>]) -> Result<(), Fault> {
        debug_assert!(self.scratch.frames.is_empty());
        debug_assert!(self.scratch.refs.is_empty() && self.scratch.scalars.is_empty());
        let index = self.image.body_index(function).ok_or(Fault::InvalidEntry)?;
        self.enter_body(index, None, None, EntryArguments::Ingress(arguments))
    }

    fn enter_body(
        &mut self,
        index: BodyIndex,
        retained: Option<Arc<CodeLease>>,
        closure: Option<GcSlot>,
        arguments: EntryArguments<'_>,
    ) -> Result<(), Fault> {
        let image = self.image;
        let lease = retained.as_ref().unwrap_or(&image.code);
        let body = lease.body(index).ok_or(Fault::InvalidEntry)?;
        if arguments.len() != body.signature.params.len() {
            return Err(Fault::InvalidEntry);
        }
        let [rbase, sbase] = [self.scratch.refs.len(), self.scratch.scalars.len()];
        let frame = CallFrame::new(
            index,
            body.entry_pc,
            self.scratch.image_index(retained.is_some())?,
            [rbase, sbase],
            ReturnTo::Caller(ResultSlot::Unit),
        )?;
        let [refs, scalars] = frame.bank_ends(body)?;
        self.scratch
            .reserve(refs, scalars, retained.is_some(), self.limits)?;
        self.scratch.refs.resize(refs, GcSlot::NULL);
        self.scratch.scalars.resize(scalars, 0);
        let mut r = rbase;
        let mut s = sbase;
        if let Some(closure) = closure {
            // SAFETY: callable admission proved this is a live generated closure.
            // Its caller-owned slot remains rooted below the new frame.
            let (refs, scalars) =
                unsafe { (self.heap.refs(closure)?, self.heap.scalars(closure)?) };
            if body.closure_captures != Some([refs.len(), scalars.len()]) {
                return Err(Fault::InvalidCallable);
            }
            self.scratch.refs[r..r + refs.len()].copy_from_slice(refs);
            self.scratch.scalars[s..s + scalars.len()].copy_from_slice(scalars);
            r += refs.len();
            s += scalars.len();
        }
        self.write_arguments(&body.signature.params, arguments, [r, s])?;
        if let Some(lease) = retained {
            self.scratch.images.push(lease);
        }
        self.scratch.frames.push(frame);
        self.poll()
    }

    fn write_arguments(
        &mut self,
        types: &[Ty],
        arguments: EntryArguments<'_>,
        [mut r, mut s]: [usize; 2],
    ) -> Result<(), Fault> {
        let arguments = match arguments {
            EntryArguments::Ingress(arguments) => arguments,
            EntryArguments::Selected { refs, scalars } => {
                debug_assert_eq!(types.len(), refs.len() + scalars.len());
                debug_assert_eq!(
                    types
                        .iter()
                        .filter(|ty| SlotBank::for_value(ty) == SlotBank::Ref)
                        .count(),
                    refs.len()
                );
                self.scratch.refs[r..r + refs.len()].copy_from_slice(refs);
                self.scratch.scalars[s..s + scalars.len()].copy_from_slice(scalars);
                return Ok(());
            }
        };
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

    fn run_loop(&mut self, fault_origin: &mut FaultOrigin) -> Result<Value, Fault> {
        self.run_from(0, fault_origin)
    }

    fn run_from(&mut self, floor: usize, fault_origin: &mut FaultOrigin) -> Result<Value, Fault> {
        match self.drive_from(floor, fault_origin, &mut None, None)? {
            RunOutcome::Complete(value) => Ok(value),
            RunOutcome::Waiting(_) | RunOutcome::Yielded => Err(Fault::SuspensionUnavailable),
        }
    }

    #[cfg(test)]
    fn drive_loop(
        &mut self,
        fault_origin: &mut FaultOrigin,
        budget: &mut Option<usize>,
    ) -> Result<RunOutcome, Fault> {
        self.drive_from(0, fault_origin, budget, None)
    }

    fn drive_from(
        &mut self,
        floor: usize,
        fault_origin: &mut FaultOrigin,
        budget: &mut Option<usize>,
        mut debug: Option<DebugDispatch<'_, '_>>,
    ) -> Result<RunOutcome, Fault> {
        loop {
            let frame = *self.scratch.frames.last().expect("active compact frame");
            let instruction = self.body(frame).instruction(frame.pc as usize);
            let op = instruction.opcode;
            if let Some(debug) = &mut debug {
                debug.observe(self, op);
            }
            #[cfg(test)]
            if let Some(observe) = &mut self.before_instruction {
                observe(self.heap, self.scratch, frame, op);
            }
            let s = |slot: u32| frame.scalar_base as usize + slot as usize;
            let r = |slot: u32| frame.ref_base as usize + slot as usize;
            let lanes = instruction.lanes;
            let ext = instruction.extension();
            match op {
                LoadImmI => self.scratch.scalars[s(lanes.a())] = lanes.signed_bx() as u64,
                LoadConst | LoadConstWide => {
                    self.scratch.scalars[s(lanes.a())] = self
                        .body(frame)
                        .constant_bits(instruction.index())
                        .expect("verified scalar constant");
                }
                Opcode::LoadString | Opcode::LoadStringWide => {
                    self.scratch.refs[r(lanes.a())] =
                        self.body(frame).literal_slot(instruction.index());
                }
                Opcode::MakeArrayScalar | Opcode::MakeArrayRef => {
                    let bank = if op == Opcode::MakeArrayScalar {
                        SlotBank::Scalar
                    } else {
                        SlotBank::Ref
                    };
                    self.make_array(frame, lanes.a(), lanes.b(), ext.bits(), bank)?;
                }
                Opcode::ArrayRepeatScalar | Opcode::ArrayRepeatRef => {
                    let bank = if op == Opcode::ArrayRepeatScalar {
                        SlotBank::Scalar
                    } else {
                        SlotBank::Ref
                    };
                    self.repeat_array(frame, lanes.a(), lanes.b(), lanes.c(), bank)?;
                }
                Opcode::ArrayGetScalar
                | Opcode::ArrayGetRef
                | Opcode::ArraySetScalar
                | Opcode::ArraySetRef => {
                    self.array_access(frame, op, lanes.a(), lanes.b(), lanes.c())?
                }
                Opcode::DisplayString => self.display_string(frame, lanes.a(), lanes.b())?,
                Opcode::StringPartsJoin => {
                    self.join_strings(frame, lanes.a(), lanes.b(), lanes.c())?
                }
                Opcode::StrConcatN => {
                    self.concat_strings(frame, lanes.a(), lanes.b(), lanes.c(), ext.bits())?;
                }
                Opcode::LoadStaticScalar
                | Opcode::LoadStaticRef
                | Opcode::StoreStaticScalar
                | Opcode::StoreStaticRef => {
                    if !self.access_static(frame, op, instruction.index(), lanes.a())? {
                        continue;
                    }
                }
                Opcode::MakeClosure => {
                    self.make_closure(
                        frame,
                        lanes.c(),
                        [lanes.a(), lanes.b()],
                        ClosureTarget::decode(ext.function_target()),
                    )?;
                }
                Opcode::MakeFuture => self.make_future(
                    frame,
                    lanes.c(),
                    [lanes.a(), lanes.b()],
                    BodyIndex::new(ext.function_target()),
                )?,
                Opcode::Await => {
                    match self.await_value(
                        frame,
                        lanes.a(),
                        lanes.await_result().expect("verified Await result"),
                    )? {
                        Await::Ready => {}
                        Await::Entered => {
                            if self.yield_after_transfer(budget) {
                                return Ok(RunOutcome::Yielded);
                            }
                            continue;
                        }
                        Await::Pending(pending) => {
                            return Ok(RunOutcome::Waiting(pending));
                        }
                    }
                }
                Opcode::HostGetFieldScalar
                | Opcode::HostGetFieldRef
                | Opcode::HostSetFieldScalar
                | Opcode::HostSetFieldRef => {
                    self.host_field(frame, op, lanes.a(), lanes.b(), ext.bits())?;
                }
                Opcode::CallClosure => {
                    self.poll()?;
                    self.call_closure(
                        frame,
                        lanes.a(),
                        [lanes.b(), lanes.c()],
                        ext.closure_result().expect("verified closure result"),
                    )?;
                    if self.yield_after_transfer(budget) {
                        return Ok(RunOutcome::Yielded);
                    }
                    continue;
                }
                Opcode::MakeInterface => {
                    self.make_interface(frame, lanes.a(), lanes.b(), ext.bits())?
                }
                Opcode::UpcastInterface => self.upcast_interface(frame, lanes.a(), lanes.b())?,
                Opcode::CallInterface => {
                    self.poll()?;
                    if let InterfaceDispatch::EnteredScript = self.call_interface(
                        frame,
                        lanes.a(),
                        ext.interface_contract(),
                        [lanes.b(), lanes.c()],
                        ext.interface_result().expect("verified interface result"),
                    )? {
                        if self.yield_after_transfer(budget) {
                            return Ok(RunOutcome::Yielded);
                        }
                        continue;
                    }
                }
                Opcode::MakeCellRef
                | Opcode::MakeCellScalar
                | Opcode::ReadCellRef
                | Opcode::ReadCellScalar
                | Opcode::WriteCellRef
                | Opcode::WriteCellScalar => self.cell(frame, op, lanes.a(), lanes.b())?,
                MoveScalar | MoveToOutScalar => {
                    self.scratch.scalars[s(lanes.a())] = self.scratch.scalars[s(lanes.b())];
                }
                MoveRef | MoveToOutRef => {
                    self.scratch.refs[r(lanes.a())] = self.scratch.refs[r(lanes.b())];
                }
                AddI32 | SubI32 | MulI32 | AddI64 | SubI64 | EqI32 | LtI32 | LtI64 => {
                    self.scratch.scalars[s(lanes.a())] = arithmetic(
                        op,
                        self.scratch.scalars[s(lanes.b())],
                        self.scratch.scalars[s(lanes.c())],
                    )?;
                }
                AddI32Imm | SubI32Imm | MulI32Imm => {
                    self.scratch.scalars[s(lanes.a())] = arithmetic(
                        op,
                        self.scratch.scalars[s(lanes.b())],
                        lanes.signed_c() as u64,
                    )?;
                }
                Opcode::NumericUnary | Opcode::NumericConvert | Opcode::NumericBinary => {
                    self.numeric(frame, instruction)?;
                }
                Jump | JumpLong => {
                    self.jump(frame, instruction.relative_offset());
                    continue;
                }
                JumpBack | JumpBackLong => {
                    self.poll()?;
                    self.jump(frame, instruction.relative_offset());
                    if self.yield_after_transfer(budget) {
                        return Ok(RunOutcome::Yielded);
                    }
                    continue;
                }
                JumpIfTrue | JumpIfTrueLong | JumpIfFalse | JumpIfFalseLong => {
                    let when = matches!(op, JumpIfTrue | JumpIfTrueLong);
                    if (self.scratch.scalars[s(lanes.a())] != 0) == when {
                        self.jump(frame, instruction.relative_offset());
                        continue;
                    }
                }
                Opcode::JumpIfLtI32 | Opcode::JumpIfLtI32Imm => {
                    let rhs = if op == Opcode::JumpIfLtI32 {
                        self.scratch.scalars[s(lanes.b())] as i32
                    } else {
                        lanes.signed_b()
                    };
                    let invert = lanes.flags_c() != 0;
                    if ((self.scratch.scalars[s(lanes.a())] as i32) < rhs) != invert {
                        self.jump(frame, ext.signed_offset());
                        continue;
                    }
                }
                Opcode::ForLoopI32 | Opcode::ForLoopI64 => {
                    if self.for_loop(op, s(lanes.a()), s(lanes.b()), lanes.signed_c())? {
                        if let Err(fault) = self.poll() {
                            *fault_origin = FaultOrigin::ForLoopBackEdge;
                            return Err(fault);
                        }
                        self.jump(frame, ext.signed_offset());
                        if self.yield_after_transfer(budget) {
                            return Ok(RunOutcome::Yielded);
                        }
                        continue;
                    }
                }
                Opcode::Switch => {
                    let offset = self
                        .body(frame)
                        .switch_offset(instruction.index(), self.scratch.scalars[s(lanes.a())]);
                    self.jump(frame, offset);
                    continue;
                }
                CallDirect => {
                    self.poll()?;
                    self.call(
                        frame,
                        FunctionRef::new(ext.function_target() as usize),
                        [lanes.a(), lanes.b()],
                        ext.direct_result(lanes).expect("verified direct result"),
                        debug.is_some(),
                    )?;
                    if self.yield_after_transfer(budget) {
                        return Ok(RunOutcome::Yielded);
                    }
                    continue;
                }
                Opcode::CallNative => self.call_native(frame, instruction)?,
                Opcode::MakeRange => self.make_range(
                    frame,
                    lanes,
                    ext.range_kind().expect("verified Range shape"),
                )?,
                Opcode::RangeBound => self.range_bound(
                    frame,
                    lanes,
                    ext.range_kind().expect("linked RangeBound shape"),
                )?,
                ReturnUnit | ReturnScalar | ReturnRef => {
                    self.poll()?;
                    let returned = match op {
                        ReturnUnit => Returned::Unit,
                        ReturnScalar => Returned::Scalar(self.scratch.scalars[s(lanes.a())]),
                        ReturnRef => Returned::Ref(self.scratch.refs[r(lanes.a())]),
                        _ => unreachable!("verified return"),
                    };
                    if self.scratch.frames.len() == floor + 1 {
                        return self.finish(frame, returned).map(RunOutcome::Complete);
                    }
                    self.return_to_caller(frame, returned)?;
                    continue;
                }
                Opcode::MakeStruct
                | Opcode::MakeEnum
                | Opcode::MakeResultErr
                | Opcode::MakeTuple => {
                    let AggregateSite::Construct { tag, counts } =
                        self.body(frame).aggregate_site(ext.bits())
                    else {
                        unreachable!("linked construction site");
                    };
                    let bases = [lanes.a(), lanes.b()];
                    if op == Opcode::MakeResultErr {
                        self.make_result_err(frame, lanes.c(), bases, tag, counts)?;
                    } else {
                        let allocation = if op == Opcode::MakeTuple {
                            TailAllocation::Tuple
                        } else {
                            TailAllocation::Ordinary(tag)
                        };
                        self.construct_tail(frame, lanes.c(), bases, allocation, counts)?;
                    }
                }
                Opcode::MakeErrResidual | Opcode::ForwardErrOrigin => {
                    // The sealed site has already authenticated the reserved
                    // import and exact types. This does not dispatch a native.
                    self.forward_error_trace(
                        r(lanes.a()),
                        self.scratch.refs[r(lanes.b())],
                        self.scratch.refs[r(lanes.c())],
                    )?;
                }
                Opcode::GetStructFieldScalar
                | Opcode::GetStructFieldRef
                | Opcode::GetTupleFieldScalar
                | Opcode::GetTupleFieldRef
                | Opcode::GetEnumPayloadScalar
                | Opcode::GetEnumPayloadRef
                | Opcode::EnumTag
                | Opcode::TestEnumVariant => {
                    let site = self.body(frame).aggregate_site(ext.bits());
                    self.read_aggregate(frame, lanes.a(), lanes.b(), site)?;
                }
                Opcode::SetStructFieldScalar | Opcode::SetStructFieldRef => {
                    let site = self.body(frame).aggregate_site(ext.bits());
                    self.write_struct_field(frame, lanes.a(), lanes.b(), site)?;
                }
                Poll => self.poll()?,
                Trap => return Err(Fault::Trap),
                _ => unreachable!("unsupported opcode rejected at compact link"),
            }
            self.advance(instruction.next_pc);
        }
    }

    #[inline]
    fn yield_after_transfer(&self, budget: &mut Option<usize>) -> bool {
        let Some(remaining) = budget else {
            return false;
        };
        *remaining = remaining.saturating_sub(1);
        *remaining == 0 && !self.in_static_initializer()
    }

    fn in_static_initializer(&self) -> bool {
        self.scratch
            .frames
            .iter()
            .any(|frame| matches!(frame.destination(), ReturnTo::Static(_)))
    }

    fn frame_lease(&self, frame: CallFrame) -> &Arc<CodeLease> {
        if frame.image == 0 {
            &self.image.code
        } else {
            &self.scratch.images[frame.image as usize - 1]
        }
    }

    fn body(&self, frame: CallFrame) -> &PreparedFunc {
        self.frame_lease(frame)
            .body(frame.body)
            .expect("linked body slot")
    }

    fn jump(&mut self, frame: CallFrame, offset: i64) {
        // The verifier proves that this sum is a logical start in this body.
        self.advance((i64::from(frame.pc) + offset) as usize);
    }

    fn advance(&mut self, pc: usize) {
        // Each linked body is bounded by the verified MAX_INSTRUCTIONS word budget.
        debug_assert!(pc < MAX_INSTRUCTIONS);
        self.scratch
            .frames
            .last_mut()
            .expect("active compact frame")
            .pc = pc as u32;
    }

    fn finish(&mut self, frame: CallFrame, returned: Returned) -> Result<Value, Fault> {
        match returned {
            Returned::Unit => Ok(Value::Unit),
            Returned::Scalar(bits) => Ok(Value::Scalar(bits)),
            Returned::Ref(slot) => {
                self.check_parkable(slice::from_ref(&slot), false)?;
                let ty = self.body(frame).signature.result.clone();
                // SAFETY: the return is live in the bank or leased by the
                // active lineage. There is no safepoint before registration.
                let root = unsafe { self.heap.root(slot) }?;
                Ok(Value::Ref(TypedRoot { ty, root }))
            }
        }
    }

    fn poll(&mut self) -> Result<(), Fault> {
        // SAFETY: ingress resolves same-heap roots. The active banks contain
        // only live refs, including staged values and lineage-leased literals.
        unsafe { poll_heap(self.heap, &self.scratch.refs, self.cancel, 0) }
    }

    fn location(&self, fault_origin: FaultOrigin) -> Option<Location> {
        let frame = *self.scratch.frames.last()?;
        let image = self.frame_lease(frame);
        let pc = frame.word_pc();
        let origin_pc = match fault_origin {
            FaultOrigin::Instruction => pc,
            // The offset word carries the original JumpBack poll's origin.
            FaultOrigin::ForLoopBackEdge => self.body(frame).instruction(pc).next_pc - 1,
        };
        Some(Location::at(
            image,
            frame.body,
            pc,
            origin_pc,
            frame.tail_calls_elided(),
        ))
    }
}

impl Drop for Execution<'_> {
    fn drop(&mut self) {
        self.fail_initializers(abandoned_initializer);
        self.scratch.clear();
    }
}

/// # Safety
/// `roots` must cover all live execution edges and satisfy the heap's
/// collection contract at this safepoint.
pub(super) unsafe fn poll_heap(
    heap: &mut GcHeap,
    roots: &[GcSlot],
    cancel: &CancellationToken,
    upcoming_bytes: usize,
) -> Result<(), Fault> {
    cancel.check().map_err(|_| Fault::Cancelled)?;
    if heap.collection_due_for(upcoming_bytes) {
        // SAFETY: the caller established that this is a valid safepoint.
        unsafe { heap.collect(roots) }?;
    }
    if upcoming_bytes != 0 {
        heap.check_allocation(upcoming_bytes)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Returned {
    Unit,
    Scalar(u64),
    Ref(GcSlot),
}

pub(super) fn valid_scalar(ty: &Ty, bits: u64) -> bool {
    match ty.kind() {
        TyKind::Builtin(BuiltinType::Unit) => bits == 0,
        TyKind::Builtin(BuiltinType::Bool) => bits <= 1,
        TyKind::Builtin(BuiltinType::Char) => {
            u32::try_from(bits).ok().and_then(char::from_u32).is_some()
        }
        TyKind::Builtin(BuiltinType::F32) => u32::try_from(bits).is_ok(),
        TyKind::Builtin(BuiltinType::F64) => true,
        TyKind::Builtin(builtin) => builtin.integer_bounds().is_some_and(|(min, max)| {
            let value = if min < 0 {
                i128::from(bits as i64)
            } else {
                i128::from(bits)
            };
            (min..=max).contains(&value)
        }),
        _ => false,
    }
}

fn arithmetic(op: Opcode, a: u64, b: u64) -> Result<u64, Fault> {
    let (x, y) = (a as i32, b as i32);
    let value = match op {
        AddI32 | AddI32Imm => x.checked_add(y).map(|value| value as u64),
        SubI32 | SubI32Imm => x.checked_sub(y).map(|value| value as u64),
        MulI32 | MulI32Imm => x.checked_mul(y).map(|value| value as u64),
        AddI64 => (a as i64).checked_add(b as i64).map(|value| value as u64),
        SubI64 => (a as i64).checked_sub(b as i64).map(|value| value as u64),
        EqI32 => Some(u64::from(x == y)),
        LtI32 => Some(u64::from(x < y)),
        LtI64 => Some(u64::from((a as i64) < (b as i64))),
        _ => unreachable!("verified arithmetic opcode"),
    };
    value.ok_or(Fault::Overflow)
}
