//! Restricted x64/AArch64 Cranelift frames. Never follow an FP into Rust,
//! another segment, or AOT code, even if its return PC happens to resolve.

use std::{ptr, slice};

use kagari_exec::jit::origins::{Function, Part, StackMap, Transition};

use super::{MachineSite, NativeSegment};
use crate::{
    code::BodyIndex,
    heap::{GcError, GcSlot, roots::RootVisitor},
    vm::{CallFrame, Fault},
};

const WORD: usize = size_of::<u64>();
const LINKAGE: usize = 2 * WORD;
const INVALID: GcError = GcError::InvalidSlot;

pub(super) struct Bounds {
    pub(super) low: usize,
    pub(super) high: usize,
}

impl Bounds {
    fn check_fp(&self, fp: usize) -> Result<(), GcError> {
        if size_of::<usize>() != WORD
            || fp == 0
            || !fp.is_multiple_of(LINKAGE)
            || fp < self.low
            || fp.checked_add(LINKAGE).is_none_or(|end| end > self.high)
        {
            return Err(INVALID);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Stop {
    entry_fp: usize,
    stop_pc: usize,
    exit_fp: usize,
    exit_pc: usize,
}

impl Stop {
    /// # Safety
    /// Only construct from a live JIT callback. After resumption the saved
    /// coordinates may be compared, but must not be walked again.
    pub(super) unsafe fn new(
        entry_fp: usize,
        stop_pc: usize,
        exit_fp: usize,
        exit_pc: usize,
    ) -> Self {
        Self {
            entry_fp,
            stop_pc,
            exit_fp,
            exit_pc,
        }
    }
}

pub(super) struct ActiveStop<'image> {
    stop: Stop,
    youngest: Frame<'image>,
}

#[derive(Clone, Copy)]
pub(super) struct Frame<'a> {
    fp: usize,
    base: usize,
    function: &'a Function,
    site: Transition,
    pub(super) map: StackMap,
}

impl Frame<'_> {
    fn home(&self, offset: u32) -> Result<usize, GcError> {
        let offset = offset as usize;
        if !offset.is_multiple_of(WORD) || offset >= self.function.frame_span as usize {
            return Err(INVALID);
        }
        // Both span and offset are word multiples, so the whole word fits
        // below the checked FP, without crossing the younger linkage.
        Ok(self.base + offset)
    }

    pub(super) fn visit_roots(&self, visitor: &mut RootVisitor<'_>) -> Result<usize, GcError> {
        if self.map == StackMap::EMPTY {
            return Ok(0);
        }
        let mut roots = self
            .map
            .offsets(&self.function.wide_roots)
            .ok_or(INVALID)?
            .peekable();
        let mut runs = 0;
        while let Some(first) = roots.next() {
            let mut last = first;
            while let Some(next) =
                roots.next_if(|&next| last.checked_add(WORD as u32) == Some(next))
            {
                last = next;
            }
            let address = self.home(first)?;
            let count = (self.home(last)? - address) / WORD + 1;
            // SAFETY: every intervening word is a consecutive initialized
            // GcSlot in this live machine frame. Borrow the actual homes.
            let slots = unsafe {
                slice::from_raw_parts(ptr::with_exposed_provenance::<GcSlot>(address), count)
            };
            visitor(slots)?;
            runs += 1;
        }
        Ok(runs)
    }

    fn elided(&self) -> Result<bool, GcError> {
        let Some(offset) = self.function.tail_slot else {
            return Ok(false);
        };
        let address = self.home(offset)?;
        // SAFETY: this separately mapped initialized scalar is never a GC root.
        Ok(unsafe { ptr::with_exposed_provenance::<u64>(address).read_volatile() } != 0)
    }
}

impl<'image> NativeSegment<'image> {
    fn frame(
        &self,
        stop: Stop,
        fp: usize,
        pc: usize,
        floor: usize,
    ) -> Result<Frame<'image>, GcError> {
        self.bounds.check_fp(fp)?;
        if fp > stop.entry_fp || fp < floor || pc == stop.stop_pc {
            return Err(INVALID);
        }
        let (function, site) = self.image.return_site(pc).ok_or(INVALID)?;
        let (site, map) = (site.transition, site.map);
        let boundary = fp == stop.entry_fp;
        if boundary != matches!(function.part, Part::Entry | Part::Adapter)
            || (boundary && function.runtime_body != self.runtime_body.index())
            || (function.part == Part::Adapter) != (site == Transition::Adapter)
        {
            return Err(INVALID);
        }
        if map == StackMap::NONE {
            return Err(INVALID);
        }
        let base = fp
            .checked_sub(function.frame_span as usize)
            .ok_or(INVALID)?;
        if base == 0 || base < floor || !base.is_multiple_of(WORD) {
            return Err(INVALID);
        }
        Ok(Frame {
            fp,
            base,
            function,
            site,
            map,
        })
    }

    fn youngest(&self, stop: Stop) -> Result<Frame<'image>, GcError> {
        self.bounds.check_fp(stop.entry_fp)?;
        if stop.stop_pc == 0 {
            return Err(INVALID);
        }
        // SAFETY: the entry record fits and is live throughout this stop.
        // Its saved FP belongs to Rust and need not be a frame pointer at all.
        let saved = unsafe { ptr::with_exposed_provenance::<usize>(stop.entry_fp + WORD).read() };
        if saved != stop.stop_pc {
            return Err(INVALID);
        }
        let frame = self.frame(stop, stop.exit_fp, stop.exit_pc, self.bounds.low)?;
        if !matches!(frame.site, Transition::Call(_) | Transition::Effect(_))
            || frame.map != StackMap::EMPTY
        {
            return Err(INVALID);
        }
        Ok(frame)
    }

    fn caller(&self, stop: Stop, frame: &Frame<'_>) -> Result<Option<Frame<'image>>, GcError> {
        if frame.fp == stop.entry_fp {
            return Ok(None);
        }
        // SAFETY: frame() checked the entire two-word linkage. Both words
        // are initialized by the generated prologue and stable while stopped.
        let [fp, pc] = unsafe { ptr::with_exposed_provenance::<[usize; 2]>(frame.fp).read() };
        let parent = self.frame(stop, fp, pc, frame.fp + LINKAGE)?;
        match parent.site {
            Transition::Private(_) => {}
            Transition::Adapter
                if frame.function.part == Part::Core
                    && frame.function.runtime_body == parent.function.runtime_body => {}
            _ => return Err(INVALID),
        }
        Ok(Some(parent))
    }

    pub(super) fn validate(
        &self,
        stop: Stop,
        expected: Transition,
    ) -> Result<(MachineSite, ActiveStop<'image>), GcError> {
        let frame = self.youngest(stop)?;
        if frame.site != expected {
            return Err(INVALID);
        }
        let caller = self.caller(stop, &frame)?;
        let (Transition::Call(word) | Transition::Effect(word)) = frame.site else {
            return Err(INVALID);
        };
        Ok((
            MachineSite {
                descendant: (!is_ingress(caller.as_ref()))
                    .then(|| BodyIndex::new(frame.function.runtime_body)),
                word,
                tail: frame.elided()?,
            },
            ActiveStop {
                stop,
                youngest: frame,
            },
        ))
    }

    pub(super) fn walk(
        &self,
        mut visit: impl FnMut(&Frame<'_>, bool) -> Result<(), GcError>,
    ) -> Result<(), GcError> {
        // The immutable youngest metadata and live linkage were checked
        // on suspension. Re-read all mutable homes on each collector pass.
        let active = self.active_stop.as_ref().ok_or(INVALID)?;
        let stop = active.stop;
        let mut frame = active.youngest;
        loop {
            let caller = self.caller(stop, &frame)?;
            visit(&frame, is_ingress(caller.as_ref()))?;
            let Some(parent) = caller else { return Ok(()) };
            frame = parent;
        }
    }

    pub(in crate::vm) fn visit_scripts(
        &self,
        mut visit: impl FnMut(Option<CallFrame>, BodyIndex, u32, bool) -> Option<()>,
    ) -> Result<(), Fault> {
        self.walk(|frame, ingress| {
            if matches!(frame.function.part, Part::Adapter | Part::Worker) {
                return Ok(());
            }
            let word = match frame.site {
                Transition::Call(word) | Transition::Effect(word) | Transition::Private(word) => {
                    word
                }
                _ => return Err(INVALID),
            };
            visit(
                ingress.then_some(self.ingress),
                BodyIndex::new(frame.function.runtime_body),
                word,
                frame.elided()?,
            )
            .ok_or(INVALID)
        })
        .map_err(|_| Fault::InvalidEntry)
    }
}

// Recursion may have exactly the same body as the ingress. Only the machine
// link distinguishes its private copies from the adapter's immediate child.
fn is_ingress(caller: Option<&Frame<'_>>) -> bool {
    caller.is_none_or(|frame| frame.site == Transition::Adapter)
}
