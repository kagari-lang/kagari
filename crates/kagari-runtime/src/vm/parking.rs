//! The verified logical locals of a suspended call chain. Scratch capacity,
//! outgoing windows and dead ref locals are not part of a continuation.
//!
//! Every parked frame is at an Await. A nested Future takes all inputs from
//! its captures, so CallHandoff places it immediately after the caller's
//! locals in both banks. Save that single prefix, sparsely for references.

use std::{slice, sync::Arc};

use kagari_bytecode::{
    program::DebugLocal,
    verify::{ParkLiveness, frame::Frame},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    layout::frame::{Layout, Offset},
};
use kagari_types::ty::Ty;

use crate::{
    code::Selection,
    heap::{GcHeap, GcSlot, roots::Root},
};

use super::{
    CallFrame, Execution, Fault, Location, ReturnTo,
    debug::{WatchValue, binding},
    frame::value::Value as Snapshot,
};

pub(super) struct ParkedChain {
    frames: Vec<ParkedFrame>,
    refs: Vec<ParkedRef>,
    scalars: Vec<u64>,
    max_ends: [usize; 2],
    top_ends: [usize; 2],
    // These registrations cover every collection path, not only scheduler polls.
    _refs: Option<Root>,
    _awaited: Root,
}

struct ParkedFrame {
    frame: CallFrame,
    lease: Selection,
}

struct ParkedRef {
    index: usize,
    slot: GcSlot,
    watch_only: bool,
    host_free: bool,
}

pub(super) enum ParkedWatch {
    Ready(WatchValue),
    Pack(WatchPack),
}

pub(super) enum SavedHome {
    Scalar(u64),
    Ref(GcSlot),
    Pack(WatchPack),
    Missing,
}

/// Only coordinates and immutable metadata cross the actor's poll.
pub(super) struct WatchPack {
    pub(super) bytes: usize,
    start: Offset,
    layout: Arc<Layout>,
    epoch: u64,
    ty: Ty,
}

impl WatchPack {
    #[cfg(feature = "debugger")]
    pub(super) fn inspection_bytes(&self, chain: &ParkedChain) -> Result<usize, Fault> {
        if self.bytes != 0 {
            return Ok(self.bytes);
        }
        // Unlimited heaps skip GC precharge. Use the allocator's finite-limit
        // sizing path for the selected case and all nested tails, without
        // changing the actor's quota or allocating any managed objects.
        thread_local! {
            static SIZING: GcHeap = GcHeap::with_limit(0);
        }
        let words = chain.snapshot(self.start, &self.layout);
        SIZING.with(|heap| words.charge(heap, &self.layout))
    }

    pub(super) fn finish(
        self,
        chain: &ParkedChain,
        heap: &mut GcHeap,
    ) -> Result<WatchValue, Fault> {
        let value = self.materialize(chain, heap)?;
        // SAFETY: no collection separates the fresh allocation from registration.
        Ok(WatchValue::reference(self.ty, unsafe { heap.root(value) }?))
    }

    pub(super) fn materialize(
        &self,
        chain: &ParkedChain,
        heap: &mut GcHeap,
    ) -> Result<GcSlot, Fault> {
        chain
            .snapshot(self.start, &self.layout)
            .pack(heap, &self.layout, self.epoch)
    }
}

impl ParkedChain {
    /// Snapshot a real await without modifying Scratch. Until the caller
    /// commits the wait, any error leaves the running chain intact.
    pub(super) fn capture(execution: &mut Execution<'_>, awaited: GcSlot) -> Result<Self, Fault> {
        let count = execution.scratch.frames.len();
        assert!(count != 0, "park requires a running frame");
        // SAFETY: the operand was taken from the active chain. Root it before
        // considering its local slot dead, independent of the Await mask.
        let awaited_root = unsafe { execution.heap.root(awaited) }?;
        let mut frames = Vec::new();
        reserve(&mut frames, count)?;
        let mut refs = Vec::new();
        let mut locals = [0, 0];
        let mut max_ends = [0, 0];
        let mut top_ends = [0, 0];
        for &frame in &execution.scratch.frames {
            assert!(
                matches!(frame.destination(), ReturnTo::Caller(_)),
                "active static initializers cannot park"
            );
            let bases = [frame.ref_base as usize, frame.scalar_base as usize];
            assert_eq!(bases, locals, "noncontiguous Future frames");
            let lease = execution.resolved(frame);
            let body = lease.function();
            let mask = body.park(frame.pc).expect("verified Await site");
            top_ends = frame.bank_ends(body)?;
            max_ends[0] = max_ends[0].max(top_ends[0]);
            max_ends[1] = max_ends[1].max(top_ends[1]);
            let [roots, words] = body.component_banks();
            locals = [
                if roots {
                    top_ends[0]
                } else {
                    bases[0] + body.local_refs
                },
                if words {
                    top_ends[1]
                } else {
                    bases[1] + body.local_scalars
                },
            ];
            save_refs(
                &mut refs,
                bases[0],
                &execution.scratch.refs[bases[0]..locals[0]],
                mask,
                body.values.as_deref(),
            )?;
            let lease = lease.capture();
            frames.push(ParkedFrame {
                frame: CallFrame {
                    image: 0,
                    body: lease.body.local(),
                    ..frame
                },
                lease,
            });
        }
        let mut scalars = Vec::new();
        reserve(&mut scalars, locals[1])?;
        scalars.extend_from_slice(&execution.scratch.scalars[..locals[1]]);
        let root = root_refs(execution, &mut refs, awaited)?;
        Ok(Self {
            frames,
            refs,
            scalars,
            max_ends,
            top_ends,
            _refs: root,
            _awaited: awaited_root,
        })
    }

    pub(super) fn requirements(&self) -> ([usize; 2], usize, usize) {
        (self.max_ends, self.frames.len(), self.frames.len())
    }

    /// On success the running banks become the owners of the spilled edges.
    /// On failure this continuation still owns them and Scratch is empty.
    pub(super) fn restore(&self, execution: &mut Execution<'_>) -> Result<(), Fault> {
        let (ends, frames, images) = self.requirements();
        let scratch = &mut *execution.scratch;
        debug_assert!(scratch.frames.is_empty() && scratch.images.is_empty());
        debug_assert!(scratch.refs.is_empty() && scratch.scalars.is_empty());
        scratch.reserve_chain(ends, frames, images, execution.limits)?;
        scratch.refs.resize(self.top_ends[0], GcSlot::NULL);
        for value in &self.refs {
            scratch.refs[value.index] = value.slot;
        }
        scratch.scalars.expose(self.top_ends[1]);
        scratch.scalars[..self.scalars.len()].copy_from_slice(&self.scalars);
        for saved in &self.frames {
            let mut frame = saved.frame;
            scratch.images.push(saved.lease.clone());
            frame.image = scratch.images.len() as u32;
            scratch.frames.push(frame);
        }
        Ok(())
    }

    #[cfg(feature = "debugger")]
    pub(super) fn debug_frame(&self, depth: usize) -> Option<(CallFrame, &Selection)> {
        let saved = self.frames.iter().rev().nth(depth)?;
        Some((saved.frame, &saved.lease))
    }

    pub(super) fn prepare_watch(
        &self,
        heap: &mut GcHeap,
        depth: usize,
        name: &str,
    ) -> Result<ParkedWatch, Fault> {
        let unavailable = ParkedWatch::Ready(WatchValue::UNAVAILABLE);
        let Some(saved) = self.frames.iter().rev().nth(depth) else {
            return Ok(unavailable);
        };
        let frame = saved.frame;
        let body = saved.lease.body.function();
        let Some((local, binding)) = binding(body, frame, name) else {
            return Ok(unavailable);
        };
        let SlotType::Value(ty) = &binding.storage else {
            return Ok(unavailable);
        };
        Ok(match self.saved_home(heap, saved, local, ty)? {
            SavedHome::Missing => unavailable,
            SavedHome::Pack(pack) => ParkedWatch::Pack(pack),
            SavedHome::Scalar(bits) => {
                ParkedWatch::Ready(WatchValue::scalar_value(ty.clone(), bits))
            }
            SavedHome::Ref(value) => {
                // SAFETY: the chain's registered root protects the saved edge.
                let root = unsafe { heap.root(value) }?;
                ParkedWatch::Ready(WatchValue::reference(ty.clone(), root))
            }
        })
    }

    #[cfg(feature = "debugger")]
    pub(super) fn debug_home(
        &self,
        heap: &GcHeap,
        depth: usize,
        record: usize,
    ) -> Result<SavedHome, Fault> {
        let saved = self
            .frames
            .iter()
            .rev()
            .nth(depth)
            .ok_or(Fault::InvalidEntry)?;
        let body = saved.lease.body.function();
        let pc = body.word_pc(saved.frame.pc) as u32;
        let local = body
            .debug_locals()
            .get(record)
            .filter(|local| local.pcs.contains(&pc))
            .ok_or(Fault::InvalidEntry)?;
        self.saved_home(
            heap,
            saved,
            local,
            body.debug_local_type(record).storage.semantic_type(),
        )
    }

    fn saved_home(
        &self,
        heap: &GcHeap,
        saved: &ParkedFrame,
        local: &DebugLocal,
        ty: &Ty,
    ) -> Result<SavedHome, Fault> {
        let frame = saved.frame;
        let body = saved.lease.body.function();
        let slot = usize::from(local.slot);
        if local.bank == SlotBank::Scalar {
            return Ok(SavedHome::Scalar(
                self.scalars[frame.scalar_base as usize + slot],
            ));
        }
        if let Some(home) = body.values.as_ref().and_then(|map| map.home(slot)) {
            let mask = body.park(frame.pc).expect("verified Await site");
            let [program, watched] = mask.words(slot / 64);
            if (program | watched) & (1 << (slot % 64)) == 0 {
                return Ok(SavedHome::Missing);
            }
            let start = frame.absolute(home.start);
            let words = self.snapshot(start, &home.layout);
            let bytes = match words.charge(heap, &home.layout) {
                Ok(bytes) => bytes,
                Err(Fault::InvalidAggregateLayout) => return Ok(SavedHome::Missing),
                Err(fault) => return Err(fault),
            };
            return Ok(SavedHome::Pack(WatchPack {
                bytes,
                start,
                layout: Arc::clone(&home.layout),
                epoch: saved.lease.descriptors.epoch(),
                ty: ty.clone(),
            }));
        }
        Ok(self
            .edge(frame.ref_base as usize + slot)
            .map_or(SavedHome::Missing, SavedHome::Ref))
    }

    fn edge(&self, index: usize) -> Option<GcSlot> {
        self.refs
            .binary_search_by_key(&index, |value| value.index)
            .ok()
            .map(|found| self.refs[found].slot)
    }

    fn snapshot(&self, start: Offset, layout: &Layout) -> Snapshot {
        let mut words = Snapshot::EMPTY;
        let end = start.plus(layout.width);
        words.scalars[..usize::from(layout.width.scalars)]
            .copy_from_slice(&self.scalars[start.scalars..end.scalars]);
        for (i, pos) in (start.roots..end.roots).enumerate() {
            words.roots[i] = self.edge(pos).unwrap_or(GcSlot::NULL);
        }
        words
    }

    pub(super) fn location(&self, depth: usize) -> Option<Location> {
        let saved = self.frames.iter().rev().nth(depth)?;
        Some(Location::frame(saved.lease.resolved(), saved.frame))
    }
}

fn save_refs(
    saved: &mut Vec<ParkedRef>,
    base: usize,
    slots: &[GcSlot],
    mask: &ParkLiveness,
    layout: Option<&Frame>,
) -> Result<(), Fault> {
    // Locals and aggregate root homes each visit the bank in order.
    // Resolve a shared run once for adjacent slots in the same word.
    let mut current = usize::MAX;
    let mut bits = [0; 2];
    let mut keep = |local: usize, offset: usize| -> Result<(), Fault> {
        let slot = slots[offset];
        if slot.is_null() {
            return Ok(());
        }
        if current != local / 64 {
            current = local / 64;
            bits = mask.words(current);
        }
        let bit = 1 << (local % 64);
        let program_live = bits[0] & bit != 0;
        if program_live || bits[1] & bit != 0 {
            reserve(saved, 1)?;
            saved.push(ParkedRef {
                index: base + offset,
                slot,
                watch_only: !program_live,
                // Component offsets share the owning logical local's proof.
                host_free: mask.definitely_host_free(local),
            });
        }
        Ok(())
    };
    let count = layout.map_or(slots.len(), Frame::local_count);
    for offset in 0..count {
        keep(offset, offset)?;
    }
    if let Some(layout) = layout {
        for (local, range) in layout.root_homes() {
            for offset in range {
                keep(local, offset)?;
            }
        }
    }
    Ok(())
}

fn root_refs(
    execution: &mut Execution<'_>,
    refs: &mut Vec<ParkedRef>,
    awaited: GcSlot,
) -> Result<Option<Root>, Fault> {
    // Only unproven program edges join the mandatory walk. The pending
    // operand is mandatory even when its local is dead or watch-only.
    let mut edges = Vec::new();
    reserve(&mut edges, refs.len() + 1)?;
    edges.extend(
        refs.iter()
            .filter(|value| !value.watch_only && !value.host_free)
            .map(|value| value.slot),
    );
    edges.push(awaited);
    execution.check_parkable(&edges, false)?;
    // Reuse the buffer for GC, independently of the walk's visited set.
    // Preserve every alias and absolute index except inaccessible watches.
    edges.clear();
    let mut kept = 0;
    for index in 0..refs.len() {
        let value = &refs[index];
        if value.watch_only {
            if value.host_free {
                if execution.host.is_some() {
                    execution.check_cancel()?;
                }
            } else if !execution.check_parkable(slice::from_ref(&value.slot), true)? {
                continue;
            }
        }
        edges.push(value.slot);
        refs.swap(kept, index);
        kept += 1;
    }
    refs.truncate(kept);
    if edges.is_empty() {
        return Ok(None);
    }
    execution.poll_tail([edges.len(), 0])?;
    // SAFETY: the banks are still intact through admission, and neither
    // allocation nor root registration collects. The aggregate owns the edges.
    let aggregate = unsafe { execution.heap.alloc_parked_refs(&edges) }?;
    Ok(Some(unsafe { execution.heap.root(aggregate) }?))
}

fn reserve<T>(items: &mut Vec<T>, additional: usize) -> Result<(), Fault> {
    items
        .try_reserve(additional)
        .map_err(|_| Fault::AllocationFailure)
}
