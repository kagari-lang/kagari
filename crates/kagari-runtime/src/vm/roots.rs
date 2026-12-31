//! Publish a site on transfer. Resolve its local mask only when collecting.
//! The outgoing window stays rooted independently of the local prefix.

use kagari_exec::roots::Point;

use super::{CallFrame, Execution, Fault, Scratch, poll_with, scratch::ScalarBank};
use crate::{
    code::{ExecPc, PreparedFunc, ProgramImage, Resolved, Selection},
    heap::{
        GcError, GcHeap, GcSlot,
        roots::{RootProvider, RootVisitor},
    },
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
    pub(super) fn resolve<'a>(
        self,
        active: &'a ProgramImage,
        retained: &'a [Selection],
    ) -> Resolved<'a> {
        if self.image == 0 {
            active.resolved(self.body)
        } else {
            retained[self.image as usize - 1].resolved()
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
                // Scalar-only homes have no reference range. Their
                // unused start can be beyond the physical bank.
                if let Some(home) = values.and_then(|map| map.home(slot))
                    && home.layout.width.roots != 0
                {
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

/// Keep mask retirement separate from replay: it mutates the bank once, only
/// when a poll is taken. Debugger and frameless polls already have a live bank.
pub(super) struct PollRoots<'a> {
    bank: Bank<'a>,
    /// The entire suspended chain, including ancestors below a VM reentry.
    pub(super) suspended: Option<&'a dyn RootProvider>,
}

enum Bank<'a> {
    Published(&'a [GcSlot]),
    Active {
        frames: &'a mut [CallFrame],
        refs: &'a mut [GcSlot],
        active: &'a ProgramImage,
        retained: &'a [Selection],
    },
}

struct PublishedRoots<'a> {
    refs: &'a [GcSlot],
    suspended: Option<&'a dyn RootProvider>,
}

impl RootProvider for PublishedRoots<'_> {
    fn visit(&self, visitor: &mut RootVisitor<'_>) -> Result<(), GcError> {
        visitor(self.refs)?;
        if let Some(segments) = self.suspended {
            segments.visit(visitor)?;
        }
        Ok(())
    }
}

impl<'a> PollRoots<'a> {
    pub(super) fn published(refs: &'a [GcSlot]) -> Self {
        Self {
            bank: Bank::Published(refs),
            suspended: None,
        }
    }

    #[cold]
    pub(super) fn prepare(self) -> impl RootProvider + 'a {
        let refs = match self.bank {
            Bank::Published(refs) => refs,
            Bank::Active {
                frames,
                refs,
                active,
                retained,
            } => {
                for frame in frames {
                    if frame.destination & SITE != 0 {
                        let lease = frame.resolve(active, retained);
                        frame.retire(lease.function(), refs);
                    }
                }
                refs
            }
        };
        PublishedRoots {
            refs,
            suspended: self.suspended,
        }
    }
}

impl Scratch {
    /// The heap also admits arrays with a scalar slice borrowed across the
    /// poll. Split it off before lending the collector the reference bank.
    pub(super) fn roots_and_scalars<'a>(
        &'a mut self,
        active: &'a ProgramImage,
    ) -> (PollRoots<'a>, &'a ScalarBank) {
        let Self {
            frames,
            refs,
            images,
            scalars,
            segments,
            ..
        } = self;
        let roots = PollRoots {
            bank: Bank::Active {
                frames,
                refs,
                active,
                retained: images,
            },
            suspended: (!segments.is_empty()).then_some(segments),
        };
        (roots, scalars)
    }

    /// # Safety
    /// The heap, image and published edges must belong to this activation.
    pub(super) unsafe fn poll_heap(
        &mut self,
        heap: &mut GcHeap,
        active: &ProgramImage,
        bytes: usize,
    ) -> Result<(), Fault> {
        let (roots, _) = self.roots_and_scalars(active);
        // SAFETY: the caller established the safepoint. Only dead local
        // homes are removed from the initialized bank.
        unsafe { poll_with(heap, bytes, roots) }
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::cancellation::CancellationToken;
    use kagari_exec::heap::ArrayKind;
    use std::cell::Cell;
    #[cfg(feature = "gc-stress")]
    use std::num::NonZeroU64;

    #[cfg(feature = "gc-stress")]
    use crate::compact::gc_stress::{Schedule, Stress};
    use crate::{
        code::{
            Published,
            tests::{empty_product, verify},
        },
        heap::{
            GcError, GcHeap, GcSlot,
            arrays::ArrayInit,
            roots::{RootProvider, RootVisitor},
        },
        vm::{Fault, Scratch, poll_with},
    };

    use super::PollRoots;

    struct Segments<'a> {
        runs: &'a [&'a [GcSlot]],
        passes: Cell<usize>,
    }

    impl RootProvider for Segments<'_> {
        fn visit(&self, visitor: &mut RootVisitor<'_>) -> Result<(), GcError> {
            for run in self.runs {
                visitor(run)?;
            }
            self.passes.set(self.passes.get() + 1);
            Ok(())
        }
    }

    #[test]
    fn borrowed_scalars_keep_all_segments_through_minor_and_pressure_retry() {
        let image = Published::link(
            verify(empty_product("segmented_roots")),
            &CancellationToken::default(),
        )
        .unwrap();
        let mut heap = GcHeap::new();
        let dead = heap.alloc_leaf(0, &[0; 64]).unwrap();
        // SAFETY: the old allocation becomes garbage immediately after promotion.
        unsafe { heap.collect(&[dead]) }.unwrap();
        let old = heap.live_bytes();
        let [vm, scoped, outer, inner] = [1, 2, 3, 4].map(|n| heap.alloc_leaf(0, &[n]).unwrap());
        let base = heap.scoped_reserve(1).unwrap();
        // SAFETY: no stop has intervened since allocation.
        unsafe { heap.scoped_set(base, scoped) };
        let mut scratch = Scratch::default();
        scratch.refs.push(vm);
        scratch.scalars.reserve_for_test(2);
        scratch.scalars.expose(2);
        scratch.scalars.copy_from_slice(&[u64::MAX, 42]);
        let immediate = GcSlot::inline_enum(7, Some(9)).unwrap_or(GcSlot::NULL);
        let segments = Segments {
            runs: &[&[outer, immediate], &[], &[GcSlot::NULL, inner, outer]],
            passes: Cell::new(0),
        };
        let (mut roots, _) = scratch.roots_and_scalars(&image.revision.code);
        roots.suspended = Some(&segments);
        // SAFETY: each live leaf has a VM, scoped or suspended home.
        unsafe { poll_with(&mut heap, 0, roots) }.unwrap();
        assert_eq!(segments.passes.get(), 0, "skipped poll walked roots");

        heap.set_heap_limit(heap.live_bytes());
        let live = heap.live_bytes() - old;
        let charge = heap.upcoming_array_bytes(ArrayKind::U64, 2).unwrap();
        assert!(charge > 0 && charge <= live && charge <= old);
        let (mut roots, scalars) = scratch.roots_and_scalars(&image.revision.code);
        roots.suspended = Some(&segments);
        // SAFETY: only the scalar bank is borrowed by the initializer. No leaf
        // loses its protecting home until the final unrooted collection.
        unsafe {
            let array = heap
                .init_array(
                    ArrayInit::Scalars(ArrayKind::U64, scalars),
                    |heap, bytes| poll_with(heap, bytes, roots),
                )
                .unwrap();
            // Only a full trace can reclaim the old garbage. Both it and the
            // preceding Minor have an independent verification walk.
            assert_eq!(segments.passes.get(), 4);
            assert_eq!(heap.live_bytes(), live + charge);
            assert_eq!(heap.array_scalar(array, 0), Ok(u64::MAX));
            assert_eq!(heap.array_scalar(array, 1), Ok(42));
            for (slot, expected) in [(vm, 1), (scoped, 2), (outer, 3), (inner, 4)] {
                assert_eq!(heap.scalars(slot).unwrap(), [expected]);
            }
            heap.scoped_truncate(base);
            scratch.refs.clear();
            heap.collect(&[]).unwrap();
        }
        assert_eq!(heap.live_bytes(), 0);
    }

    #[test]
    fn failed_segment_visit_aborts_discovery_and_restarts_at_the_first_run() {
        let mut heap = GcHeap::new();
        let leaf = heap.alloc_leaf(0, &[11]).unwrap();
        // SAFETY: both slots stay live through the aborted Minor and retry.
        let owner = unsafe { heap.alloc_edge(0, leaf) }.unwrap();
        let segments = Segments {
            runs: &[&[leaf], &[owner]],
            passes: Cell::new(0),
        };
        let mut roots = PollRoots::published(&[]);
        roots.suspended = Some(&segments);
        heap.collect_after_next_allocation();
        heap.alloc_leaf(0, &[0]).unwrap();
        let before = heap.live_bytes();
        heap.fail_mark_growth = true;
        // SAFETY: the two suspended runs are the complete live set.
        unsafe {
            assert!(matches!(
                poll_with(&mut heap, 0, roots),
                Err(Fault::Heap(GcError::AllocationFailure))
            ));
            assert_eq!(heap.live_bytes(), before);
            assert_eq!(segments.passes.get(), 1, "only the oracle finished");
            let mut retry = PollRoots::published(&[]);
            retry.suspended = Some(&segments);
            poll_with(&mut heap, 0, retry).unwrap();
            assert_eq!(segments.passes.get(), 3);
            assert!(heap.live_bytes() < before);
            assert_eq!(heap.refs(owner).unwrap(), [leaf]);
        }
    }

    #[cfg(feature = "gc-stress")]
    #[test]
    fn stress_replays_minor_and_start_then_remarks_the_current_segments() {
        let mut heap = GcHeap::new();
        heap.stress = Some(Stress::new(Schedule::Every(NonZeroU64::MIN)));
        let leaf = heap.alloc_leaf(0, &[17]).unwrap();
        // SAFETY: a two-edge owner outlasts the one-slot stress marking step.
        let owner = unsafe { heap.alloc(0, &[leaf, leaf], &[]) }.unwrap();
        let first = Segments {
            runs: &[&[owner]],
            passes: Cell::new(0),
        };
        let mut roots = PollRoots::published(&[]);
        roots.suspended = Some(&first);
        // SAFETY: owner protects both edges through the starting poll.
        unsafe { poll_with(&mut heap, 0, roots) }.unwrap();
        assert_eq!(first.passes.get(), 3, "Minor oracle, Minor, Start");
        let young = heap.alloc_leaf(0, &[23]).unwrap();
        let current = Segments {
            runs: &[&[owner], &[young]],
            passes: Cell::new(0),
        };
        let mut roots = PollRoots::published(&[]);
        roots.suspended = Some(&current);
        // SAFETY: the new leaf's sole home is in the added segment at Remark.
        unsafe {
            poll_with(&mut heap, 0, roots).unwrap();
            assert_eq!(
                current.passes.get(),
                3,
                "Remark oracle, Remark, Finish oracle"
            );
            assert_eq!(heap.scalars(young).unwrap(), [23]);
            assert_eq!(heap.scalars(leaf).unwrap(), [17]);
        }
        let stats = heap.stress.as_ref().unwrap().statistics();
        assert_eq!(
            (stats.completed, stats.minors, stats.interleaved_minors),
            (2, 2, 1)
        );
    }
}
