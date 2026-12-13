//! On-demand synchronous script snapshots, independent of heap values.

use std::{
    fmt,
    sync::{Arc, OnceLock},
};

use kagari_exec::exec_types::ConcreteFunctionIdentity;

use super::{Execution, Fault};
use crate::code::symbols::{ErrorSource, MethodSymbols};

const MAX_TRACE_FRAMES: usize = 128;

/// Bounded script backtrace, with no heap roots or retained execution image.
pub struct ErrorTrace {
    captured: Box<[CapturedFrame]>,
    frames: OnceLock<Box<[ErrorFrame]>>,
    pub(crate) omitted_frames: usize,
}

impl ErrorTrace {
    fn new(captured: Box<[CapturedFrame]>, omitted_frames: usize) -> Self {
        Self {
            captured,
            frames: OnceLock::new(),
            omitted_frames,
        }
    }

    pub(crate) fn resolve(&self) -> &[ErrorFrame] {
        self.frames
            .get_or_init(|| self.captured.iter().map(CapturedFrame::resolve).collect())
    }
}

impl fmt::Debug for ErrorTrace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ErrorTrace")
            .field("frames", &self.resolve())
            .field("omitted_frames", &self.omitted_frames)
            .finish()
    }
}

struct CapturedFrame {
    symbols: MethodSymbols,
    pc: u32,
    tail_calls_elided: bool,
}

impl CapturedFrame {
    fn resolve(&self) -> ErrorFrame {
        ErrorFrame {
            image_id: self.symbols.version.image.image_id,
            epoch: self.symbols.version.image.epoch,
            function: Arc::clone(&self.symbols.version.function),
            pc: self.pc as usize,
            tail_calls_elided: self.tail_calls_elided,
            source: self.symbols.source(self.pc as usize),
        }
    }
}

/// One physical frame of a script backtrace, innermost first.
#[derive(Debug)]
pub struct ErrorFrame {
    pub(crate) image_id: u64,
    pub(crate) epoch: u64,
    pub(crate) function: Arc<ConcreteFunctionIdentity>,
    pub(crate) pc: usize,
    pub(crate) tail_calls_elided: bool,
    pub(crate) source: Option<ErrorSource>,
}

impl Execution<'_> {
    pub(super) fn capture_backtrace(&self) -> Result<ErrorTrace, Fault> {
        let stack = &self.scratch.frames;
        let count = stack.len().min(MAX_TRACE_FRAMES);
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(count)
            .map_err(|_| Fault::AllocationFailure)?;
        for &frame in stack.iter().rev().take(count) {
            let body = self.body(frame);
            let pc = body.word_pc(frame.pc);
            frames.push(CapturedFrame {
                symbols: body.symbols.clone(),
                pc: pc as u32,
                tail_calls_elided: frame.tail_calls_elided(),
            });
        }
        Ok(ErrorTrace::new(
            frames.into_boxed_slice(),
            stack.len() - count,
        ))
    }
}
