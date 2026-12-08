use std::ops::Range;

use kagari_exec::exec_types::ConcreteFunctionIdentity;

use crate::{
    error::RuntimeErrorKind,
    kernel::{
        heap::{
            GcError,
            error_origins::{ErrorFrame, ErrorSource, ErrorTrace},
        },
        vm::{ExecutionError, Fault, Location},
    },
};

impl ExecutionError {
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
}

fn fault_kind(fault: &Fault) -> RuntimeErrorKind {
    match fault {
        Fault::Cancelled => RuntimeErrorKind::Cancelled,
        Fault::Overflow | Fault::Numeric(_) | Fault::Trap | Fault::WrongEnumVariant { .. } => {
            RuntimeErrorKind::ScriptTrap
        }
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
        | Fault::Heap(GcError::LimitExceeded) => RuntimeErrorKind::ResourceLimitExceeded,
        Fault::Heap(GcError::InvalidSlot) | Fault::StaleImage => RuntimeErrorKind::StaleHandle,
        Fault::AotUnavailable | Fault::SuspensionUnavailable => {
            RuntimeErrorKind::UnsupportedExecution
        }
        Fault::Host(_) | Fault::Native(_) => RuntimeErrorKind::HostCallFailure,
        Fault::NativeCallback(error) | Fault::PairBranch(error) => error.kind(),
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

    /// Source anchor, if the verified product carried one for this location.
    pub fn source(&self) -> Option<&ErrorSource> {
        self.source.as_deref()
    }
}

impl ErrorTrace {
    /// Captured constructor frames in innermost-first order.
    pub fn frames(&self) -> &[ErrorFrame] {
        &self.frames
    }

    /// Number of outer frames excluded by the trace bound.
    pub fn omitted_frames(&self) -> usize {
        self.omitted_frames
    }
}

impl ErrorFrame {
    /// Identity of the concrete function whose code contains this word PC.
    pub fn function(&self) -> &ConcreteFunctionIdentity {
        &self.function
    }

    /// Offset in Compact words within the function, not an instruction index.
    pub fn word_pc(&self) -> usize {
        self.pc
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
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }

    /// Half-open UTF-8 byte offsets in the source document.
    pub fn span(&self) -> Range<u32> {
        self.span.clone()
    }
}
