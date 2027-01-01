use std::{iter, ops::Range};

use kagari_exec::exec_types::ConcreteFunctionIdentity;

use crate::{
    code::symbols::ErrorSource,
    error::RuntimeErrorKind,
    heap::GcError,
    host::HostFault,
    vm::{
        ExecutionError, Fault, Location,
        async_failure::{AsyncBoundary, TaskCancellation, TaskFailure},
        backtrace::{ErrorFrame, ErrorTrace},
    },
};

/// Direction of a failed owned conversion relative to the requested call.
/// Collection adapters can execute script in either stage. Completed effects
/// of those calls survive a later conversion failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConversionStage {
    /// Zero-based index of the argument that failed before the requested call.
    Input { index: usize },
    /// Conversion of a returned value or a completed producer reply failed.
    /// Earlier effects remain committed.
    Output,
}

impl ConversionStage {
    pub(crate) fn failure(self, cause: Fault) -> Fault {
        Fault::Conversion {
            stage: self,
            cause: Box::new(cause),
        }
    }
}

impl ExecutionError {
    /// Whether an owned value failed conversion before or after the requested call.
    pub fn conversion_stage(&self) -> Option<ConversionStage> {
        fault_chain(&self.fault).find_map(|fault| match fault {
            Fault::Conversion { stage, .. } => Some(*stage),
            _ => None,
        })
    }

    /// Classify a failure independently of its diagnostic text or source data.
    pub fn kind(&self) -> RuntimeErrorKind {
        fault_kind(&self.fault)
    }

    /// Stable diagnostic code, including `KG_RUNTIME_CANCELLED` for cancellation.
    pub fn code(&self) -> &'static str {
        self.kind().code()
    }

    /// The failing body and word PC, when execution reached a known location.
    pub fn location(&self) -> Option<&Location> {
        self.location.as_ref()
    }

    /// The first failed Task's actor-local number, if this fault crossed a
    /// script Task dependency.
    pub fn source_task(&self) -> Option<u64> {
        self.task_failure().map(|failure| failure.source_task)
    }

    /// The producer's original cancellation reason, when recorded by its
    /// actor. Cancelling a waiter independently does not set this reason.
    pub fn source_cancellation(&self) -> Option<TaskCancellation> {
        self.task_failure()
            .and_then(|failure| failure.source_cancellation)
    }

    /// The bounded causal prefix, ordered from the failed producer outward.
    pub fn async_boundaries(&self) -> impl ExactSizeIterator<Item = &AsyncBoundary> {
        self.task_failure()
            .map_or(&[][..], |failure| failure.boundaries.as_slice())
            .iter()
            .map(AsRef::as_ref)
    }

    /// Number of outer causal sites omitted by the diagnostic budget.
    pub fn omitted_async_boundaries(&self) -> usize {
        self.task_failure().map_or(0, |failure| failure.omitted)
    }

    fn task_failure(&self) -> Option<&TaskFailure> {
        fault_chain(&self.fault).find_map(|fault| match fault {
            Fault::TaskDependency(failure) => Some(failure.as_ref()),
            _ => None,
        })
    }
}

fn fault_chain(fault: &Fault) -> impl Iterator<Item = &Fault> {
    iter::successors(Some(fault), |fault| match fault {
        Fault::NativeCallback(error) => Some(&error.fault),
        Fault::TaskDependency(error) => Some(&error.original.fault),
        Fault::PairBranch(error) => Some(&error.fault),
        Fault::ConversionMember { cause, .. } | Fault::Conversion { cause, .. } => Some(cause),
        _ => None,
    })
}

pub(crate) fn fault_kind(fault: &Fault) -> RuntimeErrorKind {
    let fault = fault_chain(fault).last().expect("the original fault");
    match fault {
        Fault::ArgumentCountMismatch { expected, actual } => {
            RuntimeErrorKind::ArgumentCountMismatch {
                expected: *expected,
                actual: *actual,
            }
        }
        Fault::ArgumentTypeMismatch {
            index,
            expected,
            actual,
        } => RuntimeErrorKind::ArgumentTypeMismatch {
            index: *index,
            expected: expected.clone(),
            actual: actual.clone(),
        },
        Fault::InvalidHandle => RuntimeErrorKind::InvalidHandle,
        Fault::Cancelled => RuntimeErrorKind::Cancelled,
        Fault::ScriptPanic(_) => RuntimeErrorKind::ScriptPanic,
        Fault::AssertionFailed(_) => RuntimeErrorKind::AssertionFailed,
        Fault::WrongVariant(_) => RuntimeErrorKind::WrongVariant,
        Fault::Overflow
        | Fault::Numeric(_)
        | Fault::InvalidClampBounds
        | Fault::Trap
        | Fault::WrongEnumVariant { .. } => RuntimeErrorKind::ScriptTrap,
        Fault::ArrayIndexOutOfBounds | Fault::StringSliceOutOfBounds { .. } => {
            RuntimeErrorKind::IndexOutOfBounds
        }
        Fault::StackOverflow | Fault::NativeStackOverflow => RuntimeErrorKind::StackOverflow,
        Fault::AllocationFailure | Fault::Heap(GcError::AllocationFailure) => {
            RuntimeErrorKind::AllocationFailure
        }
        Fault::ArrayTooLong
        | Fault::StringTooLong
        | Fault::StringFormatLimit
        | Fault::ConversionStringLimit
        | Fault::Heap(GcError::LimitExceeded) => RuntimeErrorKind::ResourceLimitExceeded,
        Fault::Heap(GcError::InvalidSlot) | Fault::StaleImage => RuntimeErrorKind::StaleHandle,
        Fault::InvalidCompletion
        | Fault::ConversionCycle
        | Fault::RecordDuplicateMember
        | Fault::ConversionDuplicateKey
        | Fault::ConversionDuplicateElement
        | Fault::RecordMissingMember => RuntimeErrorKind::ModuleValidation,
        #[cfg(feature = "serde")]
        Fault::ConversionError(_) => RuntimeErrorKind::ModuleValidation,
        Fault::RequiredAotSchedulerEntry | Fault::SuspensionUnavailable => {
            RuntimeErrorKind::UnsupportedExecution
        }
        Fault::Host(HostFault::BorrowConflict) => RuntimeErrorKind::HostBorrowConflict,
        Fault::Host(_) | Fault::Native(_) => RuntimeErrorKind::HostCallFailure,
        _ => RuntimeErrorKind::EngineFault,
    }
}

impl Location {
    /// Identity of the exact executable image, including a retained older image.
    pub fn image_id(&self) -> u64 {
        self.image_id
    }

    /// Publication epoch of the exact executable image.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Dense body address within this image, not a live call handle.
    pub fn body_index(&self) -> u32 {
        self.body.index()
    }

    /// Identity of the concrete function whose code contains this word PC.
    pub fn function(&self) -> &ConcreteFunctionIdentity {
        &self.function
    }

    /// Offset in Compact words within the function, not an instruction index.
    pub fn word_pc(&self) -> usize {
        self.pc
    }

    /// Whether self-tail frame reuse omitted earlier calls to this body.
    pub fn tail_calls_elided(&self) -> bool {
        self.tail_calls_elided
    }

    /// Source anchor, if the verified product carried one for this location.
    pub fn source(&self) -> Option<&ErrorSource> {
        self.resolved_source()
    }
}

impl ErrorTrace {
    /// Resolve script frames on first inspection, innermost first.
    pub fn frames(&self) -> &[ErrorFrame] {
        self.resolve()
    }

    /// Number of outer frames excluded by the trace bound.
    pub fn omitted_frames(&self) -> usize {
        self.omitted_frames
    }
}

impl ErrorFrame {
    /// Identity of the retained executable image that supplied this frame.
    pub fn image_id(&self) -> u64 {
        self.image_id
    }

    /// Publication epoch of the frame's executable image.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Identity of the concrete function whose code contains this word PC.
    pub fn function(&self) -> &ConcreteFunctionIdentity {
        &self.function
    }

    /// Offset in Compact words within the function, not an instruction index.
    pub fn word_pc(&self) -> usize {
        self.pc
    }

    /// Whether self-tail frame reuse omitted earlier calls to this body.
    pub fn tail_calls_elided(&self) -> bool {
        self.tail_calls_elided
    }

    /// Source anchor, if the verified product carried one for this frame.
    pub fn source(&self) -> Option<&ErrorSource> {
        self.source.as_ref()
    }
}

impl ErrorSource {
    /// The source document URI, possibly truncated at a UTF-8 boundary.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// The verified document fingerprint, for matching a host source snapshot.
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Half-open UTF-8 byte offsets in the source document.
    pub fn span(&self) -> Range<u32> {
        self.span.clone()
    }
}
