use core::cell::RefCell;
#[cfg(test)]
use std::mem;
use std::{
    ops::{Deref, DerefMut},
    sync::Arc,
};

use super::{
    CallFrame, ExecutionError, Fault, RuntimeLimits,
    native::guard::{GuardFloor, GuardScope},
    segments::Segments,
};
use crate::{code::Selection, heap::GcSlot};

#[derive(Default)]
pub(super) struct Scratch {
    pub(super) refs: Vec<GcSlot>,
    pub(super) scalars: ScalarBank,
    pub(super) frames: Vec<CallFrame>,
    pub(super) segments: Segments,
    /// Exact older frame images, in admission order. The active image
    /// is index zero and does not occupy a slot here.
    pub(super) images: Vec<Selection>,
    pub(super) guards: Vec<GuardScope>,
    /// Count protected by the suspended drive, independent of VM frame depth.
    pub(super) guard_floor: GuardFloor,
    /// A selected Native callback has no Script frame of its own. It must
    /// not acquire or release guards in the suspended caller's name.
    pub(super) reentry_floor: usize,
    pub(super) reentry_depth: u8,
    pub(super) reentry_failure: Option<Arc<ExecutionError>>,
    #[cfg(test)]
    pub(super) fail_frame_growth: bool,
    /// Count fallback work without stepping or changing dispatch eligibility.
    #[cfg(test)]
    pub(super) general_enum_effects: usize,
    #[cfg(test)]
    pub(super) general_ref_store_effects: usize,
}

/// Initialized scalar storage and the current frame's visible end.
/// Scalars are never roots. Verification proves every live read is
/// preceded by ingress or a definition, including after a frame change.
#[derive(Default)]
pub(super) struct ScalarBank {
    words: Vec<u64>,
    end: usize,
}

impl ScalarBank {
    pub(super) fn capacity(&self) -> usize {
        self.words.len()
    }

    /// The raw stage can extend past the visible prefix. Derive its
    /// pointer from the entire allocation without borrowing that prefix.
    pub(super) fn as_mut_ptr(&mut self) -> *mut u64 {
        self.words.as_mut_ptr()
    }

    #[inline]
    pub(super) fn expose(&mut self, end: usize) {
        debug_assert!(end <= self.words.len());
        self.end = end;
    }

    fn reserve(&mut self, end: usize, headroom: &mut usize) -> Result<(), Fault> {
        grow(&mut self.words, end, headroom)?;
        self.words.resize(self.words.capacity(), 0);
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn reserve_for_test(&mut self, additional: usize) {
        self.reserve(self.end + additional, &mut 0).unwrap();
    }
}

impl Deref for ScalarBank {
    type Target = [u64];

    #[inline]
    fn deref(&self) -> &[u64] {
        &self.words[..self.end]
    }
}

impl DerefMut for ScalarBank {
    #[inline]
    fn deref_mut(&mut self) -> &mut [u64] {
        &mut self.words[..self.end]
    }
}

const MAX_POOL_ENTRIES: usize = 8;
const REUSE_BYTES: usize = 64 * 1024;

/// The active frame's local and outgoing slots. A loan ends before a
/// safepoint, observer, reentry or change of frame. Scratch keeps ownership
/// of the full banks, including all roots in suspended callers.
pub(super) struct Registers<'a> {
    pub(super) refs: &'a mut [GcSlot],
    pub(super) scalars: &'a mut [u64],
}

impl Scratch {
    // Returning two slices out of line spills four words at dispatch.
    #[inline(always)]
    pub(super) fn registers(&mut self, frame: CallFrame) -> Registers<'_> {
        Registers {
            refs: &mut self.refs[frame.ref_base as usize..],
            scalars: &mut self.scalars[frame.scalar_base as usize..],
        }
    }

    pub(super) fn reusable(&self) -> bool {
        self.committed_bytes()
            .is_some_and(|bytes| bytes <= REUSE_BYTES)
    }

    /// Each existing Vec fits its own allocation. Only the sum can overflow.
    /// Speculative growth uses checked footprints in `stack_bytes` instead.
    #[inline]
    fn committed_bytes(&self) -> Option<usize> {
        total_bytes(
            self.refs.capacity() * size_of::<GcSlot>(),
            self.scalars.capacity() * size_of::<u64>(),
            self.frames.capacity() * size_of::<CallFrame>(),
            self.images.capacity() * size_of::<Selection>(),
            self.guards.capacity() * size_of::<GuardScope>(),
        )
    }

    pub(super) fn fits_entry(&self, bytes: usize, banks: [usize; 2]) -> bool {
        self.fits_chain(bytes, banks, 1, 0)
    }

    pub(super) fn fits_chain(
        &self,
        bytes: usize,
        [refs, scalars]: [usize; 2],
        frames: usize,
        images: usize,
    ) -> bool {
        stack_bytes(
            self.refs.capacity().max(refs),
            self.scalars.capacity().max(scalars),
            self.frames.capacity().max(frames),
            self.images.capacity().max(images),
            self.guards.capacity(),
        )
        .is_ok_and(|committed| committed <= bytes)
    }

    pub(super) fn image_index(&self, retained: bool) -> Result<u32, Fault> {
        if retained {
            u32::try_from(self.images.len())
                .ok()
                .and_then(|index| index.checked_add(1))
                .ok_or(Fault::StackOverflow)
        } else {
            Ok(0)
        }
    }

    /// Admit one frame whose banks end at the absolute positions `refs` and
    /// `scalars`, optionally retaining one more lease.
    pub(super) fn reserve(
        &mut self,
        refs: usize,
        scalars: usize,
        retain_image: bool,
        limits: RuntimeLimits,
    ) -> Result<(), Fault> {
        // Plain options: a `Result` temporary carries drop glue into the path.
        let (Some(frames), Some(images)) = (
            self.frames.len().checked_add(1),
            self.images.len().checked_add(usize::from(retain_image)),
        ) else {
            return Err(Fault::StackOverflow);
        };
        self.reserve_chain([refs, scalars], frames, images, limits)
    }

    /// Check a transfer within an admitted execution. Entry and resume
    /// charged all five capacities against its fixed byte limit. Only
    /// reserve_chain and reserve_guard can grow them, within that limit
    /// even on partial failure. Active calls consume no new image leases.
    #[inline]
    pub(super) fn fits_active(&self, [refs, scalars]: [usize; 2], depth: usize) -> bool {
        refs <= u32::MAX as usize
            && scalars <= u32::MAX as usize
            && refs <= self.refs.capacity()
            && scalars <= self.scalars.capacity()
            && depth <= self.frames.capacity() - self.frames.len()
    }

    #[inline]
    fn fits_limits(
        &self,
        [refs, scalars]: [usize; 2],
        images: usize,
        limits: RuntimeLimits,
    ) -> bool {
        refs <= u32::MAX as usize
            && scalars <= u32::MAX as usize
            && images <= u32::MAX as usize
            && self
                .committed_bytes()
                .is_some_and(|bytes| bytes <= limits.max_stack_bytes)
    }

    #[inline]
    fn has_capacity(&self, [refs, scalars]: [usize; 2], frames: usize, images: usize) -> bool {
        refs <= self.refs.capacity()
            && scalars <= self.scalars.capacity()
            && frames <= self.frames.capacity()
            && images <= self.images.capacity()
    }

    /// Keep caller locals and staged arguments. A verified window can start
    /// after other staged references, which must not survive the handoff.
    #[inline(always)]
    pub(super) fn enter_refs(&mut self, outgoing: usize, base: usize, users: usize, end: usize) {
        if outgoing != base {
            self.refs[outgoing..base].fill(GcSlot::NULL);
        }
        self.reset_ref_tail(base + users, end);
    }

    /// Rebuild the admitted suffix once, whether the previous frame was
    /// wider or narrower. Only the retained prefix can still contain roots.
    #[inline(always)]
    pub(super) fn reset_ref_tail(&mut self, keep: usize, end: usize) {
        debug_assert!(keep <= self.refs.len() && keep <= end);
        self.refs.truncate(keep);
        // Keep tiny handoffs inline. Restoring a wide caller (for
        // example after an array literal) needs a bulk fill.
        if end - keep <= 4 {
            while self.refs.len() < end {
                self.refs.push(GcSlot::NULL);
            }
        } else {
            self.refs.resize(end, GcSlot::NULL);
        }
    }

    /// Reserve absolute physical bank ends and total frame/lease counts. Only
    /// spare capacity may change on failure; callers commit lengths afterward.
    #[inline]
    pub(super) fn reserve_chain(
        &mut self,
        [refs, scalars]: [usize; 2],
        frames: usize,
        images: usize,
        limits: RuntimeLimits,
    ) -> Result<(), Fault> {
        if !self.fits_limits([refs, scalars], images, limits) {
            return Err(Fault::StackOverflow);
        }
        if self.has_capacity([refs, scalars], frames, images) {
            return Ok(());
        }
        self.grow_chain([refs, scalars], frames, images, limits.max_stack_bytes)
    }

    #[cold]
    fn grow_chain(
        &mut self,
        [refs, scalars]: [usize; 2],
        frames: usize,
        images: usize,
        bytes: usize,
    ) -> Result<(), Fault> {
        // Check all minimum requirements before any allocation. Reserved spare
        // capacity in any bank still belongs to this execution.
        let required = stack_bytes(
            refs.max(self.refs.capacity()),
            scalars.max(self.scalars.capacity()),
            frames.max(self.frames.capacity()),
            images.max(self.images.capacity()),
            self.guards.capacity(),
        )?;
        let mut headroom = bytes.checked_sub(required).ok_or(Fault::StackOverflow)?;
        grow(&mut self.refs, refs, &mut headroom)?;
        self.scalars.reserve(scalars, &mut headroom)?;
        #[cfg(test)]
        if frames > self.frames.capacity() && mem::take(&mut self.fail_frame_growth) {
            return Err(Fault::AllocationFailure);
        }
        grow(&mut self.frames, frames, &mut headroom)?;
        grow(&mut self.images, images, &mut headroom)
    }

    #[inline]
    pub(super) fn reserve_guard(&mut self, bytes: usize) -> Result<(), Fault> {
        if self.guards.len() < self.guards.capacity() {
            return Ok(());
        }
        let needed = self
            .guards
            .len()
            .checked_add(1)
            .ok_or(Fault::StackOverflow)?;
        let required = stack_bytes(
            self.refs.capacity(),
            self.scalars.capacity(),
            self.frames.capacity(),
            self.images.capacity(),
            needed,
        )?;
        let mut headroom = bytes.checked_sub(required).ok_or(Fault::StackOverflow)?;
        grow(&mut self.guards, needed, &mut headroom)
    }

    pub(super) fn clear(&mut self) {
        assert!(self.segments.is_empty(), "native entry still linked");
        debug_assert!(self.guards.is_empty());
        self.refs.clear();
        self.scalars.expose(0);
        self.frames.clear();
        self.images.clear();
        self.guard_floor = GuardFloor::default();
        self.reentry_floor = 0;
        self.reentry_depth = 0;
        self.reentry_failure = None;
        #[cfg(test)]
        {
            self.fail_frame_growth = false;
        }
    }
}

fn stack_bytes(
    refs: usize,
    scalars: usize,
    frames: usize,
    images: usize,
    guards: usize,
) -> Result<usize, Fault> {
    let refs = footprint(refs, size_of::<GcSlot>())?;
    let scalars = footprint(scalars, size_of::<u64>())?;
    let frames = footprint(frames, size_of::<CallFrame>())?;
    let images = footprint(images, size_of::<Selection>())?;
    let guards = footprint(guards, size_of::<GuardScope>())?;
    total_bytes(refs, scalars, frames, images, guards).ok_or(Fault::StackOverflow)
}

#[inline]
fn total_bytes(
    refs: usize,
    scalars: usize,
    frames: usize,
    images: usize,
    guards: usize,
) -> Option<usize> {
    refs.checked_add(scalars)?
        .checked_add(frames)?
        .checked_add(images)?
        .checked_add(guards)
}

fn footprint(count: usize, width: usize) -> Result<usize, Fault> {
    count.checked_mul(width).ok_or(Fault::StackOverflow)
}

fn grow<T>(storage: &mut Vec<T>, needed: usize, headroom: &mut usize) -> Result<(), Fault> {
    if needed <= storage.capacity() {
        return Ok(());
    }
    let width = size_of::<T>();
    let max = needed.saturating_add(*headroom / width);
    let target = needed.max(storage.capacity().saturating_mul(2)).min(max);
    let mut replacement = Vec::new();
    replacement
        .try_reserve_exact(target)
        .map_err(|_| Fault::AllocationFailure)?;
    let spare = footprint(replacement.capacity() - needed, width)?;
    *headroom = headroom.checked_sub(spare).ok_or(Fault::StackOverflow)?;
    replacement.append(storage);
    *storage = replacement;
    Ok(())
}

thread_local! {
    // Each synchronous call moves a loan out of TLS and back. Move just
    // the owner, leaving all five bank headers at a stable allocation.
    static POOL: RefCell<[Option<Box<Scratch>>; MAX_POOL_ENTRIES]> =
        const { RefCell::new([const { None }; MAX_POOL_ENTRIES]) };
}

pub(super) struct Loan(Option<Box<Scratch>>);

impl Loan {
    pub(super) fn take(bytes: usize, banks: [usize; 2]) -> Self {
        Self::take_chain(bytes, banks, 1, 0)
    }

    pub(super) fn take_chain(
        bytes: usize,
        banks: [usize; 2],
        frames: usize,
        images: usize,
    ) -> Self {
        let scratch = POOL.with(|pool| {
            pool.borrow_mut()
                .iter_mut()
                .find(|entry| {
                    entry
                        .as_ref()
                        .is_some_and(|s| s.fits_chain(bytes, banks, frames, images))
                })
                .and_then(Option::take)
        });
        Self(Some(scratch.unwrap_or_default()))
    }

    pub(super) fn scratch(&mut self) -> &mut Scratch {
        self.0.as_deref_mut().expect("live scratch loan")
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        let mut scratch = self.0.take().expect("live scratch loan");
        scratch.clear();
        if !scratch.reusable() {
            return;
        }
        let _ = POOL.try_with(|pool| {
            // Drop excess loans only after releasing the TLS borrow.
            if let Some(empty) = pool.borrow_mut().iter_mut().find(|slot| slot.is_none()) {
                *empty = Some(scratch);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::cancellation::CancellationToken;

    use crate::{
        code::{
            Published,
            tests::{calling_product, i32_constant, verify},
        },
        vm::{Fault, RuntimeLimits, Value, Vm},
    };

    use super::{Loan, MAX_POOL_ENTRIES, POOL, REUSE_BYTES, Scratch, stack_bytes};

    #[test]
    fn thread_cache_bounds_count_and_committed_capacity() {
        POOL.with(|pool| drop(pool.take()));
        let loans: Vec<_> = (0..MAX_POOL_ENTRIES + 3)
            .map(|_| Loan::take(usize::MAX, [0, 0]))
            .collect();
        drop(loans);
        POOL.with(|pool| {
            assert_eq!(pool.take().into_iter().flatten().count(), MAX_POOL_ENTRIES);
        });
        let mut large = Loan::take(usize::MAX, [0, 0]);
        large
            .scratch()
            .reserve(
                0,
                REUSE_BYTES / size_of::<u64>() + 1,
                false,
                RuntimeLimits::default(),
            )
            .unwrap();
        assert!(!large.scratch().reusable());
        drop(large);
        POOL.with(|pool| assert!(pool.take().iter().all(Option::is_none)));
    }

    #[test]
    fn dedicated_entry_evicts_an_oversized_idle_stack() {
        let cancel = CancellationToken::default();
        let image = Published::link(verify(calling_product(i32_constant(1), false)), &cancel)
            .unwrap()
            .revision;
        let entry = image.entry().unwrap();
        let mut vm = Vm::dedicated(image, RuntimeLimits::default());
        let scratch = vm.dedicated.as_mut().unwrap();
        scratch
            .scalars
            .reserve_for_test(REUSE_BYTES / size_of::<u64>() + 1);
        assert!(!scratch.reusable());
        assert!(matches!(vm.run(entry, &[], &cancel), Ok(Value::Unit)));
        assert!(vm.dedicated.as_ref().unwrap().reusable());
    }

    #[test]
    fn spare_capacity_still_counts_against_the_current_limits() {
        let mut scratch = Scratch::default();
        scratch
            .reserve_chain([4, 8], 3, 2, RuntimeLimits::default())
            .unwrap();
        let committed = stack_bytes(
            scratch.refs.capacity(),
            scratch.scalars.capacity(),
            scratch.frames.capacity(),
            scratch.images.capacity(),
            scratch.guards.capacity(),
        )
        .unwrap();
        let limits = RuntimeLimits {
            max_stack_bytes: committed,
            ..RuntimeLimits::default()
        };
        scratch.reserve_chain([1, 1], 3, 2, limits).unwrap();
        assert!(matches!(
            scratch.reserve_chain(
                [1, 1],
                3,
                2,
                RuntimeLimits {
                    max_stack_bytes: committed - 1,
                    ..limits
                }
            ),
            Err(Fault::StackOverflow)
        ));
        assert!(matches!(
            scratch.reserve_chain([1, 1], scratch.frames.capacity() + 1, 2, limits),
            Err(Fault::StackOverflow)
        ));
        assert!(scratch.frames.is_empty() && scratch.images.is_empty());
        assert!(scratch.refs.is_empty() && scratch.scalars.is_empty());
    }

    #[test]
    fn frame_admission_uses_current_limits_and_all_spare_storage() {
        fn committed(scratch: &Scratch) -> usize {
            stack_bytes(
                scratch.refs.capacity(),
                scratch.scalars.capacity(),
                scratch.frames.capacity(),
                scratch.images.capacity(),
                scratch.guards.capacity(),
            )
            .unwrap()
        }
        let mut scratch = Scratch::default();
        scratch
            .reserve(4, 8, false, RuntimeLimits::default())
            .unwrap();
        let tight = RuntimeLimits {
            max_stack_bytes: committed(&scratch),
            ..RuntimeLimits::default()
        };
        // The reserved capacity fits the new limit exactly.
        assert!(scratch.fits_entry(tight.max_stack_bytes, [1, 1]));
        scratch.reserve(1, 1, false, tight).unwrap();
        assert_eq!(committed(&scratch), tight.max_stack_bytes);
        let refs = scratch.refs.capacity();
        let scalars = scratch.scalars.capacity();
        let frames = scratch.frames.capacity();
        assert!(scratch.fits_active([refs, scalars], frames));
        assert!(!scratch.fits_active([refs, scalars], frames + 1));
        assert!(!scratch.fits_active([refs + 1, scalars], 1));
        assert!(!scratch.fits_active([refs, scalars + 1], 1));
        // A smaller limit, growth of the reference bank or an extra
        // image lease must fail before any lengths change.
        assert!(matches!(
            scratch.reserve(
                1,
                1,
                false,
                RuntimeLimits {
                    max_stack_bytes: tight.max_stack_bytes - 1,
                    ..tight
                }
            ),
            Err(Fault::StackOverflow)
        ));
        assert!(matches!(
            scratch.reserve(scratch.refs.capacity() + 1, 1, false, tight),
            Err(Fault::StackOverflow)
        ));
        assert!(matches!(
            scratch.reserve(1, 1, true, tight),
            Err(Fault::StackOverflow)
        ));
        // A cleanup reservation consumes space before the first guard is pushed.
        scratch
            .reserve_guard(RuntimeLimits::default().max_stack_bytes)
            .unwrap();
        assert!(!scratch.fits_entry(tight.max_stack_bytes, [1, 1]));
        assert!(matches!(
            scratch.reserve(1, 1, false, tight),
            Err(Fault::StackOverflow)
        ));
        let tight = RuntimeLimits {
            max_stack_bytes: committed(&scratch),
            ..tight
        };
        assert!(scratch.fits_entry(tight.max_stack_bytes, [1, 1]));
        // Even independently grown storage counts against the same limit.
        scratch.scalars.reserve_for_test(64);
        assert!(!scratch.fits_entry(tight.max_stack_bytes, [1, 1]));
        assert!(matches!(
            scratch.reserve(1, 1, false, tight),
            Err(Fault::StackOverflow)
        ));
    }

    #[test]
    fn committed_headroom_is_checked_before_fallible_growth() {
        let mut scratch = Scratch::default();
        scratch.scalars.reserve_for_test(16);
        let limits = RuntimeLimits {
            max_stack_bytes: 16 * size_of::<u64>(),
            ..RuntimeLimits::default()
        };
        scratch.fail_frame_growth = true;
        assert!(matches!(
            scratch.reserve(0, 0, false, limits),
            Err(Fault::StackOverflow)
        ));
        assert!(scratch.fail_frame_growth);
        assert!(matches!(
            scratch.reserve(0, 0, false, RuntimeLimits::default()),
            Err(Fault::AllocationFailure)
        ));
        assert!(scratch.frames.is_empty());
        assert!(scratch.scalars.is_empty());
    }

    #[test]
    fn chain_loan_accounts_for_all_banks_and_retained_frame_images() {
        POOL.with(|pool| drop(pool.take()));
        let mut cached = Loan::take(usize::MAX, [0, 0]);
        cached
            .scratch()
            .reserve(8, 1, false, RuntimeLimits::default())
            .unwrap();
        drop(cached);

        // The pooled entry still fits a single admission at this limit, but
        // keeping its spare ref capacity leaves no headroom for the chain.
        let banks = [3, 7];
        let limits = RuntimeLimits {
            max_stack_bytes: stack_bytes(3, 7, 3, 2, 0).unwrap(),
            ..RuntimeLimits::default()
        };
        let mut loan = Loan::take_chain(limits.max_stack_bytes, banks, 3, 2);
        let scratch = loan.scratch();
        assert_eq!(scratch.refs.capacity(), 0);
        assert!(matches!(
            scratch.reserve_chain(banks, 4, 2, limits),
            Err(Fault::StackOverflow)
        ));
        scratch.fail_frame_growth = true;
        assert!(matches!(
            scratch.reserve_chain(banks, 3, 2, limits),
            Err(Fault::AllocationFailure)
        ));
        assert!(scratch.frames.is_empty() && scratch.images.is_empty());
        assert!(scratch.refs.is_empty() && scratch.scalars.is_empty());
        scratch.reserve_chain(banks, 3, 2, limits).unwrap();
        assert!(scratch.refs.capacity() >= banks[0] && scratch.scalars.capacity() >= banks[1]);
        assert!(scratch.frames.capacity() >= 3 && scratch.images.capacity() >= 2);
    }
}
