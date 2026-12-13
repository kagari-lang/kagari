use core::cell::Cell;
use std::{mem, sync::Arc};

use super::{CallFrame, ExecutionError, Fault, Limits, native::guard::GuardScope};
use crate::{code::CodeLease, heap::GcSlot};

#[derive(Default)]
pub(super) struct Scratch {
    pub(super) refs: Vec<GcSlot>,
    pub(super) scalars: Vec<u64>,
    pub(super) frames: Vec<CallFrame>,
    /// Exact older frame images, in admission order. The active image
    /// is index zero and does not occupy a slot here.
    pub(super) images: Vec<Arc<CodeLease>>,
    /// Storage the last successful admission found sufficient, kept across
    /// pooling. It carries its byte limit and is compared with the storage
    /// again on every use, so another execution's limit decides each time.
    pub(super) admission: Admission,
    pub(super) guards: Vec<GuardScope>,
    /// A selected Native callback has no Script frame of its own. It must
    /// not acquire or release guards in the suspended caller's name.
    pub(super) reentry_floor: usize,
    pub(super) reentry_depth: u8,
    pub(super) reentry_failure: Option<Arc<ExecutionError>>,
    #[cfg(test)]
    pub(super) fail_frame_growth: bool,
}

const MAX_POOL_ENTRIES: usize = 8;
const REUSE_BYTES: usize = 64 * 1024;

/// The storage one successful admission found within a byte limit.
///
/// A need inside these capacities under the same limit requires no growth and
/// commits no bytes. The capacities are compared with the storage again on
/// every use, so growth or another byte limit returns to the ordinary path.
#[derive(Clone, Copy, Default)]
pub(super) struct Admission {
    refs: usize,
    scalars: usize,
    frames: usize,
    images: usize,
    bytes: usize,
}

/// The active frame's local and outgoing slots. A loan ends before a
/// safepoint, observer, reentry or change of frame. Scratch keeps ownership
/// of the full banks, including all roots in suspended callers.
pub(super) struct Registers<'a> {
    pub(super) refs: &'a mut [GcSlot],
    pub(super) scalars: &'a mut [u64],
}

impl Scratch {
    #[inline]
    pub(super) fn registers(&mut self, frame: CallFrame) -> Registers<'_> {
        Registers {
            refs: &mut self.refs[frame.ref_base as usize..],
            scalars: &mut self.scalars[frame.scalar_base as usize..],
        }
    }

    pub(super) fn reusable(&self) -> bool {
        stack_bytes(
            self.refs.capacity(),
            self.scalars.capacity(),
            self.frames.capacity(),
            self.images.capacity(),
            self.guards.capacity(),
        )
        .is_ok_and(|bytes| bytes <= REUSE_BYTES)
    }

    pub(super) fn fits_entry(&self, bytes: usize, banks: [usize; 2]) -> bool {
        self.fits_chain(bytes, banks, 1, 0)
    }

    fn fits_chain(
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
        limits: Limits,
    ) -> Result<(), Fault> {
        // Plain options: a `Result` temporary carries drop glue into the path.
        let (Some(frames), Some(images)) = (
            self.frames.len().checked_add(1),
            self.images.len().checked_add(usize::from(retain_image)),
        ) else {
            return Err(Fault::StackOverflow);
        };
        if self.admitted([refs, scalars], frames, images, limits) {
            return Ok(());
        }
        self.reserve_chain([refs, scalars], frames, images, limits)
    }

    /// Whether [`Self::reserve`] admits one more frame whose banks end at
    /// `ends`, so a caller that commits the lengths itself can stay inline.
    #[inline]
    pub(super) fn admits(&self, ends: [usize; 2], limits: Limits) -> bool {
        self.frames
            .len()
            .checked_add(1)
            .is_some_and(|frames| self.admitted(ends, frames, self.images.len(), limits))
    }

    /// Whether a need lies inside the recorded storage under the same byte
    /// limit, where [`Self::reserve_chain`] has already found storage sufficient.
    ///
    /// The storage is read again, so capacity gained by other means since the
    /// record leaves the decision to the ordinary path.
    #[inline]
    fn admitted(
        &self,
        [refs, scalars]: [usize; 2],
        frames: usize,
        images: usize,
        limits: Limits,
    ) -> bool {
        let admission = self.admission;
        let bound = u32::MAX as usize;
        // Item by item: an array comparison becomes unaligned vector loads
        // over freshly written slots, which stall every store they overlap.
        admission.bytes == limits.bytes
            && refs <= admission.refs
            && scalars <= admission.scalars
            && frames <= limits.frames
            && frames <= admission.frames
            && images <= admission.images
            && self.refs.capacity().min(bound) == admission.refs
            && self.scalars.capacity().min(bound) == admission.scalars
            && self.frames.capacity() == admission.frames
            && self.images.capacity().min(bound) == admission.images
    }

    /// Keep caller locals and staged arguments. A verified window can start
    /// after other staged references, which must not survive the handoff.
    #[inline]
    pub(super) fn enter_refs(&mut self, outgoing: usize, base: usize, users: usize, end: usize) {
        if outgoing != base {
            self.refs[outgoing..base].fill(GcSlot::NULL);
        }
        self.reset_ref_tail(base + users, end);
    }

    /// Rebuild the admitted suffix once, whether the previous frame was
    /// wider or narrower. Only the retained prefix can still contain roots.
    #[inline]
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

    /// Set the scalar bank's length to `end`, zero-filling what it adds.
    #[inline]
    pub(super) fn set_scalar_end(&mut self, end: usize) {
        // A callee's storage is a few words: element pushes stay inline where
        // `Vec::resize` and `extend` are calls.
        while self.scalars.len() < end {
            self.scalars.push(0);
        }
        self.scalars.truncate(end);
    }

    /// Record the storage a successful admission found under a byte limit,
    /// with the banks and leases bounded as admission bounds them.
    fn record_admission(&mut self, bytes: usize) {
        let bound = u32::MAX as usize;
        self.admission = Admission {
            refs: self.refs.capacity().min(bound),
            scalars: self.scalars.capacity().min(bound),
            frames: self.frames.capacity(),
            images: self.images.capacity().min(bound),
            bytes,
        };
    }

    /// Reserve absolute physical bank ends and total frame/lease counts. Only
    /// spare capacity may change on failure; callers commit lengths afterward.
    #[inline]
    pub(super) fn reserve_chain(
        &mut self,
        [refs, scalars]: [usize; 2],
        frames: usize,
        images: usize,
        limits: Limits,
    ) -> Result<(), Fault> {
        if frames > limits.frames
            || refs > u32::MAX as usize
            || scalars > u32::MAX as usize
            || images > u32::MAX as usize
        {
            return Err(Fault::StackOverflow);
        }
        let capacities = [
            self.refs.capacity(),
            self.scalars.capacity(),
            self.frames.capacity(),
            self.images.capacity(),
        ];
        if refs <= capacities[0]
            && scalars <= capacities[1]
            && frames <= capacities[2]
            && images <= capacities[3]
        {
            let committed = stack_bytes(
                capacities[0],
                capacities[1],
                capacities[2],
                capacities[3],
                self.guards.capacity(),
            )?;
            if committed > limits.bytes {
                return Err(Fault::StackOverflow);
            }
        } else {
            self.grow_chain([refs, scalars], frames, images, limits.bytes)?;
        }
        self.record_admission(limits.bytes);
        Ok(())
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
        grow(&mut self.scalars, scalars, &mut headroom)?;
        #[cfg(test)]
        if frames > self.frames.capacity() && mem::take(&mut self.fail_frame_growth) {
            return Err(Fault::AllocationFailure);
        }
        grow(&mut self.frames, frames, &mut headroom)?;
        grow(&mut self.images, images, &mut headroom)
    }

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
        grow(&mut self.guards, needed, &mut headroom)?;
        // This is the only growth site. Refresh here instead of testing
        // cleanup capacity in every ordinary frame admission.
        self.record_admission(bytes);
        Ok(())
    }

    pub(super) fn clear(&mut self) {
        debug_assert!(self.guards.is_empty());
        self.refs.clear();
        self.scalars.clear();
        self.frames.clear();
        self.images.clear();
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
    let images = footprint(images, size_of::<Arc<CodeLease>>())?;
    let guards = footprint(guards, size_of::<GuardScope>())?;
    refs.checked_add(scalars)
        .and_then(|bytes| bytes.checked_add(frames))
        .and_then(|bytes| bytes.checked_add(images))
        .and_then(|bytes| bytes.checked_add(guards))
        .ok_or(Fault::StackOverflow)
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
    static POOL: Cell<Vec<Scratch>> = const { Cell::new(Vec::new()) };
}

pub(super) struct Loan(Scratch);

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
            let mut entries = pool.take();
            let result = entries
                .iter()
                .rposition(|entry| entry.fits_chain(bytes, banks, frames, images))
                .map(|index| entries.swap_remove(index));
            pool.set(entries);
            result
        });
        Self(scratch.unwrap_or_default())
    }

    pub(super) fn scratch(&mut self) -> &mut Scratch {
        &mut self.0
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        let mut scratch = mem::take(&mut self.0);
        scratch.clear();
        if !scratch.reusable() {
            return;
        }
        let _ = POOL.try_with(|pool| {
            let mut entries = pool.take();
            if entries.len() < MAX_POOL_ENTRIES && entries.try_reserve(1).is_ok() {
                entries.push(scratch);
            }
            // Neither allocation nor destruction holds a borrow of TLS.
            let reentrant = pool.replace(entries);
            drop(reentrant);
        });
    }
}

#[cfg(test)]
mod tests {
    use kagari_base::cancellation::CancellationToken;

    use crate::{
        code::{
            StagedProgram,
            tests::{calling_product, i32_constant, verify},
        },
        vm::{Fault, Limits, Value, Vm},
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
            assert_eq!(pool.take().len(), MAX_POOL_ENTRIES);
        });
        let mut large = Loan::take(usize::MAX, [0, 0]);
        large
            .scratch()
            .reserve(
                0,
                REUSE_BYTES / size_of::<u64>() + 1,
                false,
                Limits::default(),
            )
            .unwrap();
        assert!(!large.scratch().reusable());
        drop(large);
        POOL.with(|pool| assert!(pool.take().is_empty()));
    }

    #[test]
    fn dedicated_entry_evicts_an_oversized_idle_stack() {
        let cancel = CancellationToken::default();
        let image = StagedProgram::link(verify(calling_product(i32_constant(1), false)), &cancel)
            .unwrap()
            .image;
        let entry = image.entry().unwrap();
        let mut vm = Vm::dedicated(image, Limits::default());
        let scratch = vm.dedicated.as_mut().unwrap();
        scratch
            .scalars
            .try_reserve_exact(REUSE_BYTES / size_of::<u64>() + 1)
            .unwrap();
        assert!(!scratch.reusable());
        assert!(matches!(vm.run(entry, &[], &cancel), Ok(Value::Unit)));
        assert!(vm.dedicated.as_ref().unwrap().reusable());
    }

    #[test]
    fn spare_capacity_still_counts_against_the_current_limits() {
        let mut scratch = Scratch::default();
        scratch
            .reserve_chain([4, 8], 3, 2, Limits::default())
            .unwrap();
        let committed = stack_bytes(
            scratch.refs.capacity(),
            scratch.scalars.capacity(),
            scratch.frames.capacity(),
            scratch.images.capacity(),
            scratch.guards.capacity(),
        )
        .unwrap();
        let limits = Limits {
            bytes: committed,
            frames: 3,
            ..Limits::default()
        };
        scratch.reserve_chain([1, 1], 3, 2, limits).unwrap();
        assert!(matches!(
            scratch.reserve_chain(
                [1, 1],
                3,
                2,
                Limits {
                    bytes: committed - 1,
                    ..limits
                }
            ),
            Err(Fault::StackOverflow)
        ));
        assert!(matches!(
            scratch.reserve_chain(
                [1, 1],
                3,
                2,
                Limits {
                    frames: 2,
                    ..limits
                }
            ),
            Err(Fault::StackOverflow)
        ));
        assert!(scratch.frames.is_empty() && scratch.images.is_empty());
        assert!(scratch.refs.is_empty() && scratch.scalars.is_empty());
    }

    #[test]
    fn a_recorded_admission_covers_only_its_storage_under_its_limit() {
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
        scratch.reserve(4, 8, false, Limits::default()).unwrap();
        let tight = Limits {
            bytes: committed(&scratch),
            ..Limits::default()
        };
        // A need inside storage already found within the limit is admitted.
        scratch.reserve(1, 1, false, tight).unwrap();
        assert_eq!(committed(&scratch), tight.bytes);
        // The record does not cover a limit that no longer holds the storage,
        // a frame beyond the frame limit, or a lease beyond the lease storage.
        assert!(matches!(
            scratch.reserve(
                1,
                1,
                false,
                Limits {
                    bytes: tight.bytes - 1,
                    ..tight
                }
            ),
            Err(Fault::StackOverflow)
        ));
        assert!(matches!(
            scratch.reserve(1, 1, false, Limits { frames: 0, ..tight }),
            Err(Fault::StackOverflow)
        ));
        assert!(matches!(
            scratch.reserve(1, 1, true, tight),
            Err(Fault::StackOverflow)
        ));
        // Storage grown by other means is no longer the recorded storage, so
        // its spare capacity counts against the limit again.
        scratch.scalars.try_reserve_exact(64).unwrap();
        assert!(matches!(
            scratch.reserve(1, 1, false, tight),
            Err(Fault::StackOverflow)
        ));
    }

    #[test]
    fn committed_headroom_is_checked_before_fallible_growth() {
        let mut scratch = Scratch::default();
        scratch.scalars.try_reserve_exact(16).unwrap();
        let limits = Limits {
            bytes: 16 * size_of::<u64>(),
            ..Limits::default()
        };
        scratch.fail_frame_growth = true;
        assert!(matches!(
            scratch.reserve(0, 0, false, limits),
            Err(Fault::StackOverflow)
        ));
        assert!(scratch.fail_frame_growth);
        assert!(matches!(
            scratch.reserve(0, 0, false, Limits::default()),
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
            .reserve(8, 1, false, Limits::default())
            .unwrap();
        drop(cached);

        // The pooled entry still fits a single admission at this limit, but
        // keeping its spare ref capacity leaves no headroom for the chain.
        let banks = [3, 7];
        let limits = Limits {
            frames: 3,
            bytes: stack_bytes(3, 7, 3, 2, 0).unwrap(),
            ..Limits::default()
        };
        let mut loan = Loan::take_chain(limits.bytes, banks, 3, 2);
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
