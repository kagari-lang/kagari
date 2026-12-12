use std::{
    collections::HashMap,
    fmt,
    ops::Range,
    sync::{Arc, OnceLock},
};

use kagari_exec::exec_types::ConcreteFunctionIdentity;

use super::{GcError, GcSlot};
use crate::code::symbols::MethodSymbols;

/// Bounded constructor trace, with no heap roots or retained execution image.
pub struct ErrorTrace {
    captured: Box<[CapturedFrame]>,
    frames: OnceLock<Box<[ErrorFrame]>>,
    pub(crate) omitted_frames: usize,
}

impl ErrorTrace {
    pub(crate) fn new(captured: Box<[CapturedFrame]>, omitted_frames: usize) -> Self {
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

pub(crate) struct CapturedFrame {
    pub(crate) symbols: MethodSymbols,
    pub(crate) pc: u32,
    pub(crate) tail_calls_elided: bool,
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

/// A frame captured at a reporting `Err` constructor, innermost first.
#[derive(Debug)]
pub struct ErrorFrame {
    pub(crate) image_id: u64,
    pub(crate) epoch: u64,
    pub(crate) function: Arc<ConcreteFunctionIdentity>,
    pub(crate) pc: usize,
    pub(crate) tail_calls_elided: bool,
    pub(crate) source: Option<ErrorSource>,
}

/// An optional source anchor with a bounded URI and a UTF-8 byte span.
#[derive(Debug, Clone)]
pub struct ErrorSource {
    pub(crate) uri: Arc<str>,
    pub(crate) fingerprint: u64,
    pub(crate) span: Range<u32>,
}

/// Keys are original, nonmoving slots, never registered roots. The owning heap
/// exclusively controls insertion and prunes the table before every sweep.
#[derive(Default)]
pub(super) struct ErrorOrigins(HashMap<GcSlot, Arc<ErrorTrace>>);

impl ErrorOrigins {
    pub(super) fn reserve(&mut self) -> Result<(), GcError> {
        self.0
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)
    }

    /// Call only with capacity reserved and the new object still live.
    pub(super) fn insert_new(&mut self, slot: GcSlot, trace: Arc<ErrorTrace>) {
        let previous = self.0.insert(slot, trace);
        debug_assert!(
            previous.is_none(),
            "sweep must remove the prior occupant's trace"
        );
    }

    pub(super) fn trace(&self, slot: GcSlot) -> Option<&Arc<ErrorTrace>> {
        self.0.get(&slot)
    }

    /// Call after a complete mark and before reclaiming any object in this heap.
    pub(super) unsafe fn prune_marked(&mut self) {
        // SAFETY: only live same-heap objects are registered. No earlier
        // collection could have recycled a key without pruning it here.
        self.0
            .retain(|&slot, _| unsafe { slot.0.expect("error origin object").is_marked() });
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}
