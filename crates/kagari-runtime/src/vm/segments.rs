//! One stack-local link per Runtime → generated JIT entry. Only synchronous
//! callbacks can observe the stopped chain; no VM bank address survives entry.

use std::{iter, ptr::NonNull};

use kagari_exec::jit::{JitImage, origins::Transition};

use super::{CallFrame, Fault, Scratch};
use crate::{
    code::BodyIndex,
    heap::{
        GcError,
        roots::{RootProvider, RootVisitor},
    },
};
use walk::{ActiveStop, Bounds, Stop};
#[cfg(feature = "gc-stats")]
use {crate::heap::roots::MachineWalk, kagari_exec::jit::origins::StackMap, std::time::Instant};

mod walk;

#[cfg(all(test, target_pointer_width = "64"))]
mod tests;

// Erase only the image lifetime. Recover it for at most the duration of the
// Scratch loan, never by manufacturing a 'static reference to a code lease.
type Link = Option<NonNull<()>>;

#[derive(Default)]
pub(super) struct Segments(Link);

// SAFETY: push requires exclusive, same-thread execution through pop. Only an
// empty chain can be returned to a pool or transferred with its owning actor.
unsafe impl Send for Segments {}

impl Segments {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &NativeSegment<'_>> {
        let mut link = self.0;
        iter::from_fn(move || {
            // SAFETY: links are live, immovable stack locals until pop, which
            // needs exclusive access to the borrowed chain.
            let segment = unsafe { link?.cast::<NativeSegment<'_>>().as_ref() };
            link = segment.previous;
            Some(segment)
        })
    }
}

/// The ingress keeps its own lease. Only a private descendant needs a
/// separate address in the adopted image.
pub(super) struct MachineSite {
    pub(super) descendant: Option<BodyIndex>,
    pub(super) word: u32,
    pub(super) tail: bool,
}

pub(super) struct NativeSegment<'view> {
    previous: Link,
    image: &'view JitImage,
    bounds: Bounds,
    pub(super) index: usize,
    // The callback can project a private child over this VM slot. The saved
    // image index still selects the pinned lease if either VM vector moves.
    ingress: CallFrame,
    runtime_body: BodyIndex,
    entry_identity: Option<(usize, usize)>,
    active_stop: Option<ActiveStop<'view>>,
}

impl<'view> NativeSegment<'view> {
    pub(super) fn new(scratch: &Scratch, image: &'view JitImage, low: usize, high: usize) -> Self {
        let ingress = *scratch.frames.last().expect("admitted JIT entry");
        let runtime_body = if ingress.image == 0 {
            ingress.body
        } else {
            scratch.images[ingress.image as usize - 1]
                .body
                .function()
                .native_index()
                .expect("retained JIT address")
        };
        Self {
            previous: scratch.segments.0,
            image,
            bounds: Bounds { low, high },
            index: scratch.frames.len() - 1,
            ingress,
            runtime_body,
            entry_identity: None,
            active_stop: None,
        }
    }

    /// # Safety
    /// Keep this local at a stable address, its image and ingress lease alive,
    /// and Scratch and its chain on this thread until the matching pop. Do not
    /// unwind across the invocation. Only access the chain from stopped callbacks.
    pub(super) unsafe fn push(&mut self, scratch: &mut Scratch) {
        assert_eq!(scratch.segments.0, self.previous);
        assert_eq!(scratch.frames.len(), self.index + 1);
        scratch.segments.0 = Some(NonNull::from(self).cast());
    }

    /// # Safety
    /// Called immediately after this invocation returns, before another stop or
    /// releasing any lease. Nested invocations must already have been popped.
    pub(super) unsafe fn pop(&mut self, scratch: &mut Scratch) {
        assert_eq!(scratch.segments.0, Some(NonNull::from(&*self).cast()));
        scratch.segments.0 = self.previous;
        assert!(self.active_stop.is_none());
    }
}

/// The stop is armed only for the dynamic extent of one callback.
pub(super) struct Suspension(NonNull<()>);

impl Drop for Suspension {
    fn drop(&mut self) {
        // SAFETY: suspend_segment requires this guard to drop before pop,
        // after all nested invocations and loans of this stop have ended.
        unsafe { self.0.cast::<NativeSegment<'_>>().as_mut() }.active_stop = None;
    }
}

impl Scratch {
    /// Publish the current stop without walking the private ancestors.
    ///
    /// # Safety
    /// Called by the top linked entry before any inspection or safepoint on
    /// every callback. FP records and mapped homes must obey the Cranelift JIT
    /// ABI, be initialized and stable until resumption, and lie in the supplied
    /// thread bounds. Drop the guard before resumption or pop, with no
    /// outstanding segment loans.
    pub(super) unsafe fn suspend_segment(
        &mut self,
        entry_fp: usize,
        stop_pc: usize,
        exit_fp: usize,
        exit_pc: usize,
        expected: Transition,
    ) -> Result<(MachineSite, Suspension), Fault> {
        let link = self.segments.0.ok_or(Fault::InvalidEntry)?;
        // SAFETY: push pins this record. Exclusive Scratch access precludes
        // simultaneous walks and only the innermost record is republished.
        let segment = unsafe { link.cast::<NativeSegment<'_>>().as_mut() };
        let identity = (entry_fp, stop_pc);
        // SAFETY: the caller supplies the live machine stop described above.
        let stop = unsafe { Stop::new(entry_fp, stop_pc, exit_fp, exit_pc) };
        if self.frames.len() != segment.index + 1
            || segment.active_stop.is_some()
            || segment.entry_identity.is_some_and(|old| old != identity)
        {
            return Err(Fault::InvalidEntry);
        }
        let (result, active) = segment
            .validate(stop, expected)
            .map_err(|_| Fault::InvalidEntry)?;
        segment.entry_identity = Some(identity);
        segment.active_stop = Some(active);
        Ok((result, Suspension(link)))
    }
}

impl RootProvider for Segments {
    fn visit(&self, visitor: &mut RootVisitor<'_>) -> Result<(), GcError> {
        #[cfg(feature = "gc-stats")]
        let start = Instant::now();
        #[cfg(feature = "gc-stats")]
        let mut stats = MachineWalk::default();
        for segment in self.iter() {
            #[cfg(feature = "gc-stats")]
            {
                stats.segments += 1;
            }
            segment.walk(|frame, _| {
                let _runs = frame.visit_roots(visitor)?;
                #[cfg(feature = "gc-stats")]
                {
                    stats.frames += 1;
                    stats.empty += usize::from(frame.map == StackMap::EMPTY);
                    stats.runs += _runs;
                }
                Ok(())
            })?;
        }
        #[cfg(feature = "gc-stats")]
        stats.finish(start.elapsed());
        Ok(())
    }
}
