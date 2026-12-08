//! The verified logical locals of a suspended call chain. Scratch capacity,
//! outgoing windows and dead ref locals are not part of a continuation.

use std::{slice, sync::Arc};

use kagari_bytecode::compact::{program::SlotBank, verify::ParkKind};

use crate::kernel::{
    code::CodeLease,
    heap::{GcHeap, GcSlot, roots::Root},
};

use super::{CallFrame, Execution, Fault, Location, ReturnTo, result::capture_source};

/// A named local at the saved PC. A reference roots the same object, not a
/// copy of its mutable contents, and may outlive the parked task.
#[derive(Debug)]
pub(in crate::kernel) enum WatchValue {
    Scalar(u64),
    Ref(Root),
    Unavailable,
}

pub(super) struct ParkedChain {
    frames: Vec<ParkedFrame>,
    max_ends: [usize; 2],
    top_ends: [usize; 2],
    // These registrations cover every collection path, not only scheduler polls.
    _refs: Option<Root>,
    _awaited: Option<Root>,
}

struct ParkedFrame {
    frame: CallFrame,
    lease: Arc<CodeLease>,
    refs: Vec<ParkedRef>,
    scalars: Vec<u64>,
}

struct ParkedRef {
    index: usize,
    slot: GcSlot,
    watch_only: bool,
}

impl ParkedChain {
    /// Snapshot without modifying Scratch. Until the caller commits the wait
    /// or requeues the task, any error leaves the running chain intact.
    pub(super) fn capture(
        execution: &mut Execution<'_>,
        awaited: Option<GcSlot>,
    ) -> Result<Self, Fault> {
        let count = execution.scratch.frames.len();
        assert!(count != 0, "park requires a running frame");
        assert!(
            execution
                .scratch
                .frames
                .iter()
                .all(|frame| !matches!(frame.destination(), ReturnTo::Static(_))),
            "active static initializers cannot park"
        );
        // SAFETY: the operand was taken from the active chain. Root it before
        // considering its local slot dead, independent of the Await mask.
        let awaited_root = awaited
            .map(|slot| unsafe { execution.heap.root(slot) })
            .transpose()?;
        let mut frames = Vec::new();
        reserve(&mut frames, count)?;
        let mut max_ends = [0, 0];
        let mut top_ends = [0, 0];
        for (index, &frame) in execution.scratch.frames.iter().enumerate() {
            let kind = if index + 1 == count && awaited.is_none() {
                ParkKind::Before
            } else {
                ParkKind::Continuation
            };
            top_ends = frame.bank_ends(execution.body(frame))?;
            max_ends[0] = max_ends[0].max(top_ends[0]);
            max_ends[1] = max_ends[1].max(top_ends[1]);
            frames.push(ParkedFrame::snapshot(execution, frame, kind)?);
        }
        let mut edges = Vec::new();
        for frame in &frames {
            reserve(&mut edges, frame.refs.len())?;
            edges.extend(
                frame
                    .refs
                    .iter()
                    .filter(|value| !value.watch_only)
                    .map(|value| value.slot),
            );
        }
        if let Some(slot) = awaited {
            reserve(&mut edges, 1)?;
            edges.push(slot);
        }
        // Program edges are checked together so the retention walk can share
        // visitation across frames and aliases. Watch-only edges are optional.
        if !edges.is_empty() {
            execution.check_parkable(&edges, false)?;
        }
        if awaited.is_some() {
            edges.pop();
        }
        for frame in &mut frames {
            reserve(&mut edges, frame.refs.len())?;
            let mut kept = 0;
            for index in 0..frame.refs.len() {
                let value = &frame.refs[index];
                if !value.watch_only
                    || execution.check_parkable(slice::from_ref(&value.slot), true)?
                {
                    if value.watch_only {
                        edges.push(value.slot);
                    }
                    frame.refs.swap(kept, index);
                    kept += 1;
                }
            }
            frame.refs.truncate(kept);
        }
        let refs = if edges.is_empty() {
            None
        } else {
            // SAFETY: the banks are still intact, and neither allocation nor
            // root registration collects. The aggregate owns the parked edges.
            let aggregate = unsafe { execution.heap.alloc_parked_refs(&edges) }?;
            Some(unsafe { execution.heap.root(aggregate) }?)
        };
        Ok(Self {
            frames,
            max_ends,
            top_ends,
            _refs: refs,
            _awaited: awaited_root,
        })
    }

    pub(super) fn requirements(&self, current: &Arc<CodeLease>) -> ([usize; 2], usize, usize) {
        let images = self
            .frames
            .iter()
            .filter(|frame| !Arc::ptr_eq(current, &frame.lease))
            .count();
        (self.max_ends, self.frames.len(), images)
    }

    /// On success the running banks become the owners of the spilled edges.
    /// On failure this continuation still owns them and Scratch is empty.
    pub(super) fn restore(&self, execution: &mut Execution<'_>) -> Result<(), Fault> {
        let current = &execution.image.code;
        let (ends, frames, images) = self.requirements(current);
        let scratch = &mut *execution.scratch;
        debug_assert!(scratch.frames.is_empty() && scratch.images.is_empty());
        debug_assert!(scratch.refs.is_empty() && scratch.scalars.is_empty());
        scratch.reserve_chain(ends, frames, images, execution.limits)?;
        scratch.refs.resize(self.top_ends[0], GcSlot::NULL);
        scratch.scalars.resize(self.top_ends[1], 0);
        for saved in &self.frames {
            let mut frame = saved.frame;
            frame.image = if Arc::ptr_eq(current, &saved.lease) {
                0
            } else {
                scratch.images.push(saved.lease.clone());
                scratch.images.len() as u32
            };
            let base = frame.scalar_base as usize;
            scratch.scalars[base..base + saved.scalars.len()].copy_from_slice(&saved.scalars);
            // Do not restore dead entries: another frame may own a live entry
            // at that physical index. The outgoing areas were already consumed.
            for value in &saved.refs {
                scratch.refs[value.index] = value.slot;
            }
            scratch.frames.push(frame);
        }
        Ok(())
    }

    pub(super) fn watch(
        &self,
        heap: &mut GcHeap,
        depth: usize,
        name: &str,
    ) -> Result<WatchValue, Fault> {
        let Some(frame) = self.frames.iter().rev().nth(depth) else {
            return Ok(WatchValue::Unavailable);
        };
        frame.watch(heap, name)
    }

    pub(super) fn location(&self) -> Location {
        let saved = self.frames.last().expect("parked call chain");
        let frame = saved.frame;
        let pc = frame.word_pc();
        let body = saved.lease.body(frame.body).expect("retained parked body");
        let origin = body.origin(pc);
        Location {
            image_id: saved.lease.image_id(),
            body: frame.body,
            pc,
            tail_calls_elided: frame.tail_calls_elided(),
            origin: origin.cloned(),
            source: capture_source(&saved.lease, origin),
        }
    }
}

impl ParkedFrame {
    fn watch(&self, heap: &mut GcHeap, name: &str) -> Result<WatchValue, Fault> {
        let body = self
            .lease
            .body(self.frame.body)
            .expect("retained parked body");
        let mut matches = body
            .debug_locals()
            .iter()
            .filter(|local| local.name == name && local.pcs.contains(&self.frame.pc));
        let Some(local) = matches.next() else {
            return Ok(WatchValue::Unavailable);
        };
        // Compact debug intervals do not carry lexical priority. Don't guess
        // when more than one distinct binding owns this name at the savepoint.
        if matches.any(|other| (other.bank, other.slot) != (local.bank, local.slot)) {
            return Ok(WatchValue::Unavailable);
        }
        let slot = usize::from(local.slot);
        match local.bank {
            SlotBank::Scalar => Ok(WatchValue::Scalar(self.scalars[slot])),
            SlotBank::Ref => {
                let index = self.frame.ref_base as usize + slot;
                let Some(value) = self.refs.iter().find(|value| value.index == index) else {
                    // Includes watch-only values filtered by the retention check.
                    return Ok(WatchValue::Unavailable);
                };
                // SAFETY: the snapshot's aggregate root protects this saved
                // edge in the same actor heap until registration succeeds.
                Ok(WatchValue::Ref(unsafe { heap.root(value.slot) }?))
            }
        }
    }

    fn snapshot(
        execution: &Execution<'_>,
        mut frame: CallFrame,
        kind: ParkKind,
    ) -> Result<Self, Fault> {
        let body = execution.body(frame);
        let mask = body.park(frame.pc, kind).expect("verified park savepoint");
        let base = frame.ref_base as usize;
        let watch_mask = mask.watch_mask();
        let mut refs = Vec::new();
        for (offset, &slot) in execution.scratch.refs[base..base + body.total_refs]
            .iter()
            .enumerate()
        {
            if slot.is_null() {
                continue;
            }
            let program_live = bit(mask.ref_mask(), offset);
            if program_live || (!watch_mask.is_empty() && bit(watch_mask, offset)) {
                reserve(&mut refs, 1)?;
                refs.push(ParkedRef {
                    index: base + offset,
                    slot,
                    watch_only: !program_live,
                });
            }
        }
        let base = frame.scalar_base as usize;
        let mut scalars = Vec::new();
        reserve(&mut scalars, body.total_scalars)?;
        scalars.extend_from_slice(&execution.scratch.scalars[base..base + body.total_scalars]);
        let lease = execution.frame_lease(frame).clone();
        frame.image = 0;
        Ok(Self {
            frame,
            lease,
            refs,
            scalars,
        })
    }
}

fn bit(mask: &[u64], index: usize) -> bool {
    mask[index / u64::BITS as usize] & (1 << (index % u64::BITS as usize)) != 0
}

fn reserve<T>(items: &mut Vec<T>, additional: usize) -> Result<(), Fault> {
    items
        .try_reserve(additional)
        .map_err(|_| Fault::AllocationFailure)
}
