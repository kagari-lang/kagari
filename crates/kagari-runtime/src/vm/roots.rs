//! Publish a site on transfer. Resolve its local mask only when collecting.
//! The outgoing window stays rooted independently of the local prefix.

use kagari_exec::roots::Point;
use std::sync::Arc;

use super::{CallFrame, Execution, Fault, Scratch, poll_with, scratch::ScalarBank};
use crate::{
    code::{CodeLease, ExecPc, PreparedFunc},
    heap::{GcHeap, GcSlot},
};

/// Use two spare bits below the frame's diagnostic flags. An ordinary PC
/// (including a debugger stop) makes no claim about dead locals.
#[derive(Clone, Copy)]
#[repr(u32)]
pub(super) enum RootSite {
    All = 0,
    Inputs = 1 << 23,
    Suspended = 1 << 24,
}

const SITE: u32 = RootSite::Inputs as u32 | RootSite::Suspended as u32;

impl CallFrame {
    pub(super) fn lease<'a>(
        self,
        active: &'a Arc<CodeLease>,
        retained: &'a [Arc<CodeLease>],
    ) -> &'a Arc<CodeLease> {
        if self.image == 0 {
            active
        } else {
            &retained[self.image as usize - 1]
        }
    }

    /// No poll may intervene while a call still needs a local receiver.
    /// A retained direct call can allocate after its inputs are staged.
    /// Its outgoing window remains rooted independently of the local mask.
    #[inline]
    pub(super) fn publish(&mut self, pc: ExecPc, site: RootSite) {
        self.pc = pc;
        self.destination = (self.destination & !SITE) | site as u32;
    }

    /// Consume this publication once. A later stage of the same operation
    /// can install new locals that did not exist in its input mask.
    pub(super) fn retire(&mut self, body: &PreparedFunc, refs: &mut [GcSlot]) {
        let site = self.destination & SITE;
        self.destination &= !SITE;
        let roots = if self.native_window()
            && let Some(layout) = &body.boundary
        {
            &layout.roots
        } else {
            &body.local_roots
        };
        let Some(roots) = roots else {
            return;
        };
        if site == 0 {
            return;
        }
        let pc = body.word_pc(self.pc) as u32;
        let point = if site == RootSite::Suspended as u32 {
            Point::suspended(pc)
        } else {
            Point::before(pc)
        };
        let start = self.ref_base as usize;
        let values = body.values.as_deref().filter(|_| !self.native_window());
        let output = if self.native_window() {
            body.native_output(self.pc).map(|home| home.logical)
        } else {
            values
                .and_then(|_| body.access(self.pc))
                .and_then(|op| op.output)
        };
        for (chunk, live) in roots.masks(point).enumerate() {
            let base = chunk * 64;
            for bit in 0..(roots.locals - base).min(64) {
                let slot = base + bit;
                if live & (1 << bit) != 0 || output.is_some_and(|dst| usize::from(dst) == slot) {
                    continue;
                }
                refs[start + slot] = GcSlot::NULL;
                if let Some(home) = values.and_then(|map| map.home(slot)) {
                    let first = start + home.start.roots;
                    refs[first..first + usize::from(home.layout.width.roots)].fill(GcSlot::NULL);
                }
            }
        }
    }
}

impl Execution<'_> {
    /// # Safety
    /// All live edges must be published or registered before this poll.
    pub(super) unsafe fn poll_heap(&mut self, bytes: usize) -> Result<(), Fault> {
        // SAFETY: the caller established the safepoint for this activation.
        unsafe { self.scratch.poll_heap(self.heap, &self.image.code, bytes) }
    }
}

impl Scratch {
    /// The heap also admits arrays with a scalar slice borrowed across the
    /// poll. Split it off before lending the collector the reference bank.
    pub(super) fn roots_and_scalars<'a>(
        &'a mut self,
        active: &'a Arc<CodeLease>,
    ) -> (impl FnOnce() -> &'a [GcSlot], &'a ScalarBank) {
        let Self {
            frames,
            refs,
            images,
            scalars,
            ..
        } = self;
        (move || prepare(frames, refs, active, images), scalars)
    }

    /// # Safety
    /// The heap, image and published edges must belong to this activation.
    pub(super) unsafe fn poll_heap(
        &mut self,
        heap: &mut GcHeap,
        active: &Arc<CodeLease>,
        bytes: usize,
    ) -> Result<(), Fault> {
        let (roots, _) = self.roots_and_scalars(active);
        // SAFETY: the caller established the safepoint. Only dead local
        // homes are removed from the initialized bank.
        unsafe { poll_with(heap, bytes, roots) }
    }
}

#[cold]
fn prepare<'a>(
    frames: &mut [CallFrame],
    refs: &'a mut [GcSlot],
    active: &Arc<CodeLease>,
    retained: &[Arc<CodeLease>],
) -> &'a [GcSlot] {
    for frame in frames {
        if frame.destination & SITE != 0 {
            let lease = frame.lease(active, retained);
            let body = lease.body(frame.body).expect("admitted frame");
            frame.retire(body, refs);
        }
    }
    refs
}
