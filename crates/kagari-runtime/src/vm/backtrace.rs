//! On-demand synchronous script snapshots, independent of heap values.

#[cfg(feature = "jit-dump")]
use std::io::{self, Write};
use std::{
    fmt,
    sync::{Arc, OnceLock},
};

use kagari_exec::exec_types::ConcreteFunctionIdentity;

#[cfg(feature = "jit-dump")]
use super::CallFrame;
use super::{Execution, Fault};
use crate::code::symbols::{ErrorSource, MethodSymbols};
#[cfg(feature = "jit-dump")]
use crate::{code::compiled::NativeTier, jit_metrics};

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
        #[cfg(feature = "jit-dump")]
        if jit_metrics::enabled() {
            dump_snapshot(self, stack, &frames);
        }
        Ok(ErrorTrace::new(
            frames.into_boxed_slice(),
            stack.len() - count,
        ))
    }
}

// Record only actual transfers. An installed entry or a final call site
// cannot distinguish a private child from a fallback at the same word.
// The reentry edge is independent of how its first script frame executes.
#[cfg(feature = "jit-dump")]
impl CallFrame {
    const JIT: u32 = 1 << 26;
    const AOT: u32 = 2 << 26;
    const PRIVATE: u32 = 3 << 26;
    const REENTERED: u32 = 1 << 25;

    pub(super) fn mark_native(&mut self, tier: NativeTier) {
        self.destination |= match tier {
            NativeTier::Jit => Self::JIT,
            NativeTier::Aot => Self::AOT,
        };
    }

    pub(super) fn mark_private(&mut self) {
        self.destination |= Self::PRIVATE;
    }

    pub(super) fn mark_reentry(&mut self) {
        self.destination |= Self::REENTERED;
    }

    fn route(self) -> &'static str {
        match self.destination & Self::PRIVATE {
            Self::JIT => "jit",
            Self::AOT => "aot",
            Self::PRIVATE => "private",
            _ => "interpreted",
        }
    }

    fn reentered(self) -> bool {
        self.destination & Self::REENTERED != 0
    }
}

/// Explicit captures may originate in observed or interpreted code
/// outside a private JIT metrics scope. Keep a snapshot contiguous.
#[cfg(feature = "jit-dump")]
fn dump_snapshot(execution: &Execution<'_>, stack: &[CallFrame], frames: &[CapturedFrame]) {
    let mut out = io::stderr().lock();
    let omitted = stack.len() - frames.len();
    let _ = writeln!(out, "JIT_STACK,frames={},omitted={omitted}", frames.len());
    for (&frame, captured) in stack.iter().rev().zip(frames) {
        let version = &captured.symbols.version.image;
        let _ = writeln!(
            out,
            "JIT_FRAME,{},reentry={},image={},epoch={},body={},word={},elided={}",
            frame.route(),
            frame.reentered(),
            version.image_id,
            version.epoch,
            execution.frame_lease(frame).local_index(frame.body).index(),
            captured.pc,
            captured.tail_calls_elided
        );
    }
}
