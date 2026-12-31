//! On-demand synchronous script snapshots, independent of heap values.

#[cfg(feature = "jit-dump")]
use std::io::{self, Write};
use std::{
    fmt,
    ops::ControlFlow,
    sync::{Arc, OnceLock},
};

use kagari_exec::exec_types::ConcreteFunctionIdentity;

use super::{CallFrame, Execution, Fault, Location};
use crate::code::{
    Resolved,
    symbols::{ErrorSource, MethodSymbols},
};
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
    symbols: Arc<MethodSymbols>,
    pc: u32,
    tail_calls_elided: bool,
    #[cfg(feature = "jit-dump")]
    route: &'static str,
    #[cfg(feature = "jit-dump")]
    reentered: bool,
    #[cfg(feature = "jit-dump")]
    local: u32,
}

impl CapturedFrame {
    fn resolve(&self) -> ErrorFrame {
        ErrorFrame {
            image_id: self.symbols.image.image_id,
            epoch: self.symbols.image.epoch,
            function: Arc::clone(&self.symbols.function),
            pc: self.pc as usize,
            tail_calls_elided: self.tail_calls_elided,
            source: self.symbols.detached_source(self.pc as usize),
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
    /// Visit youngest first. Count frames beyond the limit without resolving
    /// them; a visitor that breaks needs no count of the remaining stack.
    fn visit_script_frames(
        &self,
        mut remaining: usize,
        mut visit: impl FnMut(Resolved<'_>, Option<CallFrame>, usize, bool) -> ControlFlow<()>,
    ) -> Result<usize, Fault> {
        let mut stack = self.scratch.frames.as_slice();
        let mut segments = self.scratch.segments.iter();
        let mut omitted = 0;
        loop {
            let segment = segments.next();
            // The VM ingress is a projection of this segment, not a second
            // Script frame. Real VM children (including reentry) precede it.
            let children = if let Some(segment) = segment {
                let (older, suffix) = stack
                    .split_at_checked(segment.index)
                    .ok_or(Fault::InvalidEntry)?;
                stack = older;
                suffix.get(1..).ok_or(Fault::InvalidEntry)?
            } else {
                stack
            };
            let count = children.len().min(remaining);
            omitted += children.len() - count;
            remaining -= count;
            for &frame in children.iter().rev().take(count) {
                let lease = self.resolved(frame);
                let pc = lease.function().word_pc(frame.pc);
                if visit(lease, Some(frame), pc, frame.tail_calls_elided()).is_break() {
                    return Ok(omitted);
                }
            }
            let Some(segment) = segment else {
                return Ok(omitted);
            };
            let mut done = false;
            segment.visit_scripts(|ingress, body, word, tail| {
                // The segment walker reserves None for invalid mappings.
                if done {
                    return Some(());
                }
                if remaining == 0 {
                    omitted += 1;
                    return Some(());
                }
                remaining -= 1;
                let lease = match ingress {
                    Some(frame) => self.resolved(frame),
                    None => self.image.code.native_target(body)?,
                };
                let pc = word as usize;
                lease.function().checked_instruction(pc)?;
                let elided = tail || ingress.is_some_and(CallFrame::tail_calls_elided);
                done = visit(lease, ingress, pc, elided).is_break();
                Some(())
            })?;
            if done {
                return Ok(omitted);
            }
        }
    }

    pub(super) fn script_requester(&self) -> Option<Location> {
        let mut location = None;
        self.visit_script_frames(usize::MAX, |lease, _, pc, tail| {
            let function = &lease.function().symbols.function;
            if function.declaration.module().package().as_str() == "kagari-core" {
                return ControlFlow::Continue(());
            }
            location = Some(Location::at(lease, pc, pc, tail, Some(self.cancel)));
            ControlFlow::Break(())
        })
        .ok()?;
        location
    }

    pub(super) fn capture_backtrace(&self) -> Result<ErrorTrace, Fault> {
        let count = if self.scratch.segments.is_empty() {
            self.scratch.frames.len().min(MAX_TRACE_FRAMES)
        } else {
            MAX_TRACE_FRAMES
        };
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(count)
            .map_err(|_| Fault::AllocationFailure)?;
        let omitted = self.visit_script_frames(MAX_TRACE_FRAMES, |lease, _frame, pc, tail| {
            frames.push(CapturedFrame {
                symbols: Arc::clone(&lease.function().symbols),
                pc: pc as u32,
                tail_calls_elided: tail,
                #[cfg(feature = "jit-dump")]
                route: _frame.map_or("private", CallFrame::route),
                #[cfg(feature = "jit-dump")]
                reentered: _frame.is_some_and(CallFrame::reentered),
                #[cfg(feature = "jit-dump")]
                local: lease.body.local().index(),
            });
            ControlFlow::Continue(())
        })?;
        #[cfg(feature = "jit-dump")]
        if jit_metrics::enabled() {
            dump_snapshot(&frames, omitted);
        }
        Ok(ErrorTrace::new(frames.into_boxed_slice(), omitted))
    }
}

// Record only actual transfers. An installed entry or a final call site
// cannot distinguish a private child from a fallback at the same word.
// The reentry edge is independent of how its first script frame executes.
#[cfg(feature = "jit-dump")]
impl CallFrame {
    const JIT: u32 = 1 << 26;
    const AOT: u32 = 2 << 26;
    const TIER: u32 = Self::JIT | Self::AOT;
    const REENTERED: u32 = 1 << 25;

    pub(super) fn mark_native(&mut self, tier: NativeTier) {
        self.destination |= match tier {
            NativeTier::Jit => Self::JIT,
            NativeTier::Aot => Self::AOT,
        };
    }

    pub(super) fn mark_reentry(&mut self) {
        self.destination |= Self::REENTERED;
    }

    fn route(self) -> &'static str {
        match self.destination & Self::TIER {
            Self::JIT => "jit",
            Self::AOT => "aot",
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
fn dump_snapshot(frames: &[CapturedFrame], omitted: usize) {
    let mut out = io::stderr().lock();
    let _ = writeln!(out, "JIT_STACK,frames={},omitted={omitted}", frames.len());
    for captured in frames {
        let version = &captured.symbols.image;
        let _ = writeln!(
            out,
            "JIT_FRAME,{},reentry={},image={},epoch={},body={},word={},elided={}",
            captured.route,
            captured.reentered,
            version.image_id,
            version.epoch,
            captured.local,
            captured.pc,
            captured.tail_calls_elided
        );
    }
}
