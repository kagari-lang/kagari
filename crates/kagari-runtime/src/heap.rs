//! Standalone, nonmoving, stop-the-world heap for managed objects.
//!
//! Managed slots hold null, an inline enum, or an object address, not a handle.
//! Only the verified reference bank, admitted object edges, and registered
//! scopes/roots may supply slots at safepoints. Inactive scratch entries and
//! other copies may become stale; an address does not prove liveness or ownership.

#[cfg(feature = "gc-stress")]
use crate::compact::gc_stress::Stress;
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use core::{error::Error, fmt};
#[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
use std::time::Instant;
use std::{alloc::Layout, slice, sync::Arc};

use crate::{code::CodeLease, host::HostHandle};

#[cfg(test)]
use std::mem;

use self::{
    barrier::Remembered,
    callables::{Callable, CallableTable, NAMED_CALLABLE_TAG, read_named},
    futures::FutureTable,
    page::{Classes, PagePool, SLOT_SIZES},
    roots::{Root, RootSlab},
    storage::{Block, GcPtr, HOST_PROXY_LAYOUT, ObjectLayout, StringBuilder},
    structure_origins::StructureOrigins,
};

pub(super) mod arrays;
mod barrier;
pub(super) mod callables;
mod futures;
#[cfg(feature = "gc-stats")]
mod metrics;
pub(super) mod page;
pub(super) mod roots;
pub(super) mod storage;
pub(super) mod strings;
mod structure_origins;
#[cfg(any(test, feature = "gc-stress"))]
mod verify;

#[cfg(test)]
mod tests;

const MIN_THRESHOLD: usize = 256 * 1024;

fn object_storage_bytes(layout: Layout, class: Option<usize>) -> usize {
    class.map_or(layout.size(), |index| SLOT_SIZES[index])
}

/// A managed bank or tail entry. Only object slots carry provenance. Copying
/// or comparing a slot neither roots it nor validates it for a later safepoint.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub(super) struct GcSlot(storage::SlotWord);

const _: () = assert!(size_of::<GcSlot>() == size_of::<usize>());

/// A copied, unrooted carrier from an immutable interface box.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InterfaceReceiver {
    Ref(GcSlot),
    Scalar(u64),
}

impl InterfaceReceiver {
    pub(super) fn banks(&self) -> (&[GcSlot], &[u64]) {
        match self {
            Self::Ref(slot) => (slice::from_ref(slot), &[]),
            Self::Scalar(bits) => (&[], slice::from_ref(bits)),
        }
    }

    pub(super) fn is_null(self) -> bool {
        matches!(self, Self::Ref(slot) if slot.is_null())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GcError {
    InvalidSlot,
    InvalidIndex,
    LayoutOverflow,
    AllocationFailure,
    LimitExceeded,
    NativeFinalizerPanicked,
}

impl fmt::Display for GcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidSlot => "expected a non-null slot or a root owned by this heap",
            Self::InvalidIndex => "managed tail index out of bounds",
            Self::LayoutOverflow => "invalid or overflowing managed allocation layout",
            Self::AllocationFailure => "managed heap allocation failed",
            Self::LimitExceeded => "actor managed heap limit exceeded",
            Self::NativeFinalizerPanicked => "native finalizer panicked; managed heap quarantined",
        })
    }
}

impl Error for GcError {}

/// Owns object storage, external roots, and any active handle scopes. VM roots
/// are supplied as a borrowed slice at each safepoint, not registered here.
pub(super) struct GcHeap {
    #[cfg(feature = "gc-stats")]
    metrics: metrics::Metrics,
    literals: strings::LoadedLiterals,
    callables: CallableTable,
    futures: FutureTable,
    structure_origins: StructureOrigins,
    classes: Classes,
    dirty: Remembered,
    reserved_string: Option<(GcPtr, usize)>,
    individual: Vec<Block>,
    pool: Option<PagePool>,
    roots: RootSlab,
    scoped: Vec<GcSlot>,
    static_roots: Vec<GcSlot>,
    finalizers: Vec<GcPtr>,
    quarantined: bool,
    live_bytes: usize,
    max_live_bytes: usize,
    min_threshold: usize,
    next_threshold: usize,
    #[cfg(feature = "gc-stress")]
    pub(super) stress: Option<Stress>,
    #[cfg(test)]
    pub(super) fail_mark_growth: bool,
    #[cfg(test)]
    pub(super) fail_object_allocation: bool,
    #[cfg(test)]
    pub(super) fail_literal_attachment: bool,
}

impl Default for GcHeap {
    fn default() -> Self {
        Self::with_limit(usize::MAX)
    }
}

impl GcHeap {
    pub(super) fn with_limit(max_live_bytes: usize) -> Self {
        Self {
            #[cfg(feature = "gc-stats")]
            metrics: Default::default(),
            literals: Default::default(),
            callables: CallableTable::default(),
            futures: FutureTable::default(),
            structure_origins: StructureOrigins::default(),
            classes: Classes::default(),
            dirty: Remembered::default(),
            reserved_string: None,
            individual: Vec::new(),
            pool: None,
            roots: RootSlab::default(),
            scoped: Vec::new(),
            static_roots: Vec::new(),
            finalizers: Vec::new(),
            quarantined: false,
            live_bytes: 0,
            max_live_bytes,
            min_threshold: MIN_THRESHOLD,
            next_threshold: MIN_THRESHOLD,
            #[cfg(feature = "gc-stress")]
            stress: None,
            #[cfg(test)]
            fail_mark_growth: false,
            #[cfg(test)]
            fail_object_allocation: false,
            #[cfg(test)]
            fail_literal_attachment: false,
        }
    }

    #[cfg(test)]
    pub(super) fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(super) fn live_bytes(&self) -> usize {
        self.live_bytes
    }

    pub(super) fn use_page_pool(&mut self, pool: PagePool) {
        debug_assert_eq!(self.live_bytes, 0);
        self.pool = Some(pool);
    }

    #[cfg(test)]
    pub(super) fn with_page_pool(pool: PagePool) -> Self {
        let mut heap = Self::new();
        heap.use_page_pool(pool);
        heap
    }

    /// Allocate an unrooted leaf. Allocation never runs GC.
    pub(super) fn alloc_leaf(&mut self, tag: u16, scalars: &[u64]) -> Result<GcSlot, GcError> {
        // SAFETY: a leaf has no edges to validate.
        unsafe { self.allocate(tag, &[], scalars) }
    }

    /// Allocate an unrooted proxy for a capability, not its Rust payload.
    /// Allocation never runs GC. The proxy does not pin a HostStore entry.
    pub(super) fn alloc_host_handle(&mut self, handle: HostHandle) -> Result<GcSlot, GcError> {
        let (ptr, large) = self.reserve_object_storage(HOST_PROXY_LAYOUT)?;
        // SAFETY: this fresh unpublished slot has the exact Host proxy layout.
        unsafe { ptr.initialize_host_handle(handle, large) };
        Ok(GcSlot::from_ptr(ptr))
    }

    /// Read the capability only from a managed Host proxy. This does not
    /// validate its authority, generation, or permission against the HostStore.
    ///
    /// # Safety
    /// Object slots must be live in this heap or leased immutable literals.
    /// Non-objects and all other object kinds return `None`.
    pub(super) unsafe fn host_handle(&self, slot: GcSlot) -> Option<HostHandle> {
        // SAFETY: the caller keeps the non-null object live and readable.
        unsafe { slot.ptr()?.host_handle() }
    }

    /// Allocate an unrooted object with typed reference and scalar tails.
    /// Allocation does not run GC. To use the result after a safepoint, keep it
    /// reachable through a supplied root, a scope, or a live object edge.
    ///
    /// # Safety
    /// Every object slot in `refs` must point to its original live object in
    /// this heap or to an immutable literal leased for the heap's use. Other
    /// cross-heap, reclaimed, or recycled pointers may not enter traced tails.
    pub(super) unsafe fn alloc(
        &mut self,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        // SAFETY: the caller validates the traced edges.
        unsafe { self.allocate(tag, refs, scalars) }
    }

    /// Allocate an immutable tuple with the same physical tails as an aggregate.
    ///
    /// # Safety
    /// `refs` must satisfy `alloc`'s edge contract.
    pub(super) unsafe fn alloc_tuple(
        &mut self,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        let layout = ObjectLayout::tuple(refs.len(), scalars.len())?;
        // SAFETY: the layout matches the caller's verified live edges.
        unsafe { self.allocate_tails(layout, 0, refs, scalars) }
    }

    /// Inspect tuple membership only, not the edges of other managed objects.
    ///
    /// # Safety
    /// Object slots must be live in this heap or leased immutable literals.
    pub(super) unsafe fn tuple_refs(&self, slot: GcSlot) -> Option<&[GcSlot]> {
        let ptr = slot.ptr()?;
        // SAFETY: the caller keeps the object live and the heap borrow excludes mutation.
        unsafe { ptr.is_tuple().then(|| ptr.refs()) }
    }

    /// Copy the parked reference bank into one traced aggregate. Its length is
    /// independent of a single frame's slot indices. Allocation never runs GC.
    ///
    /// # Safety
    /// The edges must satisfy `alloc`'s liveness and ownership contract. The
    /// caller must keep the aggregate reachable at later safepoints.
    pub(super) unsafe fn alloc_parked_refs(&mut self, refs: &[GcSlot]) -> Result<GcSlot, GcError> {
        // SAFETY: the caller validates the parked bank's traced edges.
        unsafe { self.alloc(0, refs, &[]) }
    }

    /// Allocate an immutable interface box with one exact receiver. The
    /// application identifies a witness in this actor's lineage, not an image.
    ///
    /// # Safety
    /// A reference receiver must be live and satisfy `alloc`'s edge contract.
    pub(super) unsafe fn alloc_interface(
        &mut self,
        application: u32,
        receiver: InterfaceReceiver,
    ) -> Result<GcSlot, GcError> {
        let (refs, scalars) = receiver.banks();
        // SAFETY: the caller establishes receiver liveness and ownership.
        let slot = unsafe { self.alloc(0, refs, scalars) }?;
        // SAFETY: the one-field box hasn't been published or collected.
        unsafe {
            slot.ptr()
                .expect("allocated interface box")
                .seal_interface(application)
        };
        Ok(slot)
    }

    /// # Safety
    /// Object slots must be live in this heap or leased literals. The recovered
    /// edge is not a root by itself.
    pub(super) unsafe fn interface(&self, slot: GcSlot) -> Option<(u32, InterfaceReceiver)> {
        // SAFETY: the caller keeps any object live and readable.
        unsafe { slot.ptr()?.interface() }
    }

    /// Allocate typed capture tails and register their actor-local code lease.
    /// Neither allocation nor metadata registration can collect.
    ///
    /// # Safety
    /// The capture slices must be exact for `target`, with reference liveness
    /// as in `alloc`. Generated code must belong to this actor's installation
    /// lineage. The caller roots the result before the next safepoint.
    pub(super) unsafe fn alloc_callable(
        &mut self,
        target: Callable<&Arc<CodeLease>>,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        match target {
            Callable::Named(function) => {
                debug_assert!(refs.is_empty() && scalars.is_empty());
                self.alloc_leaf(NAMED_CALLABLE_TAG, &[function.index() as u64])
            }
            Callable::Generated { lease, body } => {
                let tag = lease.body(body).ok_or(GcError::InvalidSlot)?.closure_tag();
                let (tag, bind) = match self.callables.selection(tag) {
                    Some(image) if image == lease.image_id() => (tag, false),
                    Some(_) => (0, true),
                    None => (tag, true),
                };
                let layout = ObjectLayout::closure(tag, refs.len(), scalars.len())?;
                if bind {
                    self.callables.reserve(tag)?;
                }
                // SAFETY: the caller verifies the exact live capture tails.
                let slot = unsafe { self.allocate_tails(layout, tag, refs, scalars) }?;
                if bind {
                    self.callables
                        .insert_new(slot, tag, Arc::clone(lease), body);
                }
                Ok(slot)
            }
        }
    }

    /// # Safety
    /// Object slots must name live, correctly typed callables in this heap.
    pub(super) unsafe fn callable(&self, slot: GcSlot) -> Option<Callable<&Arc<CodeLease>>> {
        // SAFETY: the caller keeps the object live and readable.
        unsafe { read_named(slot) }
            .map(Callable::Named)
            .or_else(|| unsafe { self.callables.get(slot) })
    }

    /// Allocate an ordinary box with a single traced edge.
    ///
    /// # Safety
    /// The edge must satisfy `alloc`'s liveness and ownership contract.
    pub(super) unsafe fn alloc_edge(&mut self, tag: u16, edge: GcSlot) -> Result<GcSlot, GcError> {
        let layout = ObjectLayout::new(1, 0)?;
        // SAFETY: the fixed layout exactly matches the one live edge.
        unsafe { self.allocate_tails(layout, tag, &[edge], &[]) }
    }

    // Callers establish that refs are valid traced edges.
    unsafe fn allocate(
        &mut self,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        let layout = ObjectLayout::new(refs.len(), scalars.len())?;
        // SAFETY: this layout was built for the supplied, caller-validated tails.
        unsafe { self.allocate_tails(layout, tag, refs, scalars) }
    }

    // The layout must match the supplied tails, with valid traced edges.
    unsafe fn allocate_tails(
        &mut self,
        layout: ObjectLayout,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        let (ptr, large) = self.reserve_object_storage(layout.complete())?;
        // SAFETY: the new slot/block is exclusive, aligned, and fits this layout.
        unsafe { ptr.initialize(layout, tag, refs, scalars, large) };
        Ok(GcSlot::from_ptr(ptr))
    }

    // Slot charges are positive. Zero rejects all of them even on an
    // empty heap. A failed post-store append revokes this limit even
    // in a leaf. Only a rooted transfer can restore it.
    pub(super) fn reservation_ceiling(&self) -> usize {
        #[cfg(test)]
        if self.fail_object_allocation {
            return 0;
        }
        if self.quarantined || self.dirty.full_required {
            return 0;
        }
        self.max_live_bytes
            .min(self.next_threshold.saturating_sub(1))
    }

    #[cfg(feature = "jit-dump")]
    pub(super) fn record_inline(hits: [usize; SLOT_SIZES.len()]) {
        jit_metrics::inline(hits, SLOT_SIZES);
    }

    // The caller owns the same initialization obligation as for new storage.
    #[inline]
    fn reserve_existing(&mut self, class: usize) -> Option<GcPtr> {
        let bytes = *SLOT_SIZES.get(class)?;
        // A miss leaves collection and failure selection to the ordinary
        // allocator. Check pressure against the charge we would commit.
        let live = self.live_bytes.checked_add(bytes)?;
        if live > self.reservation_ceiling() {
            return None;
        }
        let ptr = self.classes.existing(class)?;
        self.live_bytes = live;
        #[cfg(feature = "jit-dump")]
        jit_metrics::allocation(bytes, false);
        Some(ptr)
    }

    // Callers must initialize the returned object before it can be observed.
    fn reserve_object_storage(&mut self, layout: Layout) -> Result<(GcPtr, bool), GcError> {
        self.check_quarantine()?;
        #[cfg(test)]
        if mem::take(&mut self.fail_object_allocation) {
            return Err(GcError::AllocationFailure);
        }
        let class = Classes::class_for(layout);
        let bytes = object_storage_bytes(layout, class);
        let live_bytes = self.admit_bytes(bytes)?;
        let (ptr, large) = if let Some(class) = class {
            (self.classes.allocate(class, self.pool.as_ref())?, false)
        } else {
            self.individual
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
            let block = Block::new(layout)?;
            let ptr = block.object_ptr();
            self.individual.push(block);
            (ptr, true)
        };
        self.live_bytes = live_bytes;
        #[cfg(feature = "jit-dump")]
        jit_metrics::allocation(bytes, large);
        Ok((ptr, large))
    }

    /// Publish a complete, flat UTF-8 allocation as a collectible leaf.
    /// Allocation and publication do not collect; the caller roots the result.
    pub(super) fn finish_string(&mut self, builder: StringBuilder) -> Result<GcSlot, GcError> {
        self.check_quarantine()?;
        let block = builder.finish(false);
        let live_bytes = self.admit_bytes(block.size())?;
        self.individual
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)?;
        let slot = GcSlot::from_ptr(block.object_ptr());
        #[cfg(feature = "jit-dump")]
        jit_metrics::allocation(block.size(), true);
        self.individual.push(block);
        self.live_bytes = live_bytes;
        Ok(slot)
    }

    fn admit_bytes(&self, bytes: usize) -> Result<usize, GcError> {
        self.live_bytes
            .checked_add(bytes)
            .filter(|&next| next <= self.max_live_bytes)
            .ok_or(GcError::LimitExceeded)
    }

    pub(super) fn check_allocation(&self, upcoming_bytes: usize) -> Result<(), GcError> {
        self.admit_bytes(upcoming_bytes).map(|_| ())
    }

    pub(super) fn upcoming_tail_bytes(
        &self,
        refs: usize,
        scalars: usize,
    ) -> Result<usize, GcError> {
        if self.max_live_bytes == usize::MAX {
            return Ok(0);
        }
        let layout = ObjectLayout::new(refs, scalars)?.complete();
        Ok(self.upcoming_object_bytes(layout))
    }

    pub(super) fn upcoming_host_handle_bytes(&self) -> usize {
        self.upcoming_object_bytes(HOST_PROXY_LAYOUT)
    }

    pub(super) fn upcoming_future_bytes(
        &self,
        refs: usize,
        scalars: usize,
    ) -> Result<usize, GcError> {
        if self.max_live_bytes == usize::MAX {
            return Ok(0);
        }
        Ok(self.upcoming_object_bytes(ObjectLayout::future(refs, scalars)?.complete()))
    }

    fn upcoming_object_bytes(&self, layout: Layout) -> usize {
        if self.max_live_bytes == usize::MAX {
            return 0;
        }
        object_storage_bytes(layout, Classes::class_for(layout))
    }

    /// # Safety
    /// Object slots must be live in this heap or leased immutable literals.
    pub(super) unsafe fn string(&self, slot: GcSlot) -> Result<&str, GcError> {
        let ptr = slot.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: liveness is established by the caller; the borrow excludes GC.
        unsafe { ptr.string() }
    }

    /// # Safety
    /// Object slots must be live in this heap. Null returns an error.
    pub(super) unsafe fn layout_tag(&self, slot: GcSlot) -> Result<u16, GcError> {
        if let Some((tag, _)) = slot.inline_parts() {
            return Ok(tag);
        }
        let ptr = slot.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established ownership and liveness.
        Ok(unsafe { ptr.tag() })
    }

    /// Borrow the reference tail, empty for inline enums. Use `visit_edges`
    /// for graph walks including Native payloads. A copied edge is not a root.
    ///
    /// # Safety
    /// Object slots must be live in this heap or immutable literals leased
    /// through the borrow. Null returns an error.
    pub(super) unsafe fn refs(&self, slot: GcSlot) -> Result<&[GcSlot], GcError> {
        if slot.is_inline() {
            return Ok(&[]);
        }
        let ptr = slot.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established liveness, and the borrow excludes mutation/GC.
        Ok(unsafe { ptr.refs() })
    }

    /// Visit outgoing GC edges, including Native payloads, skipping inline enums.
    ///
    /// # Safety
    /// Object slots must be live in this heap or leased immutable literals.
    /// The visitor must not reenter the heap.
    pub(super) unsafe fn visit_edges(
        &self,
        slot: GcSlot,
        visit: &mut impl FnMut(&[GcSlot]) -> Result<(), GcError>,
    ) -> Result<(), GcError> {
        if slot.is_inline() {
            return Ok(());
        }
        let ptr = slot.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller keeps the object live and the heap is shared.
        unsafe {
            ptr.visit_edges(&mut |edges| {
                for run in edges.split(|edge| edge.is_inline()) {
                    if !run.is_empty() {
                        visit(run)?;
                    }
                }
                Ok(())
            })
        }
    }

    /// Borrow the physical scalar tail (including cold Future captures).
    /// Null and inline enums have no object storage and return an error.
    ///
    /// # Safety
    /// Object slots must be live in this heap through the borrow.
    pub(super) unsafe fn scalars(&self, slot: GcSlot) -> Result<&[u64], GcError> {
        let ptr = slot.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established liveness, and the borrow excludes mutation/GC.
        Ok(unsafe { ptr.scalars() })
    }

    /// Borrow an object's scalar tail or unpack an inline enum's optional
    /// field into caller storage. Null returns an error.
    ///
    /// # Safety
    /// Object slots must satisfy `scalars`' liveness contract.
    pub(super) unsafe fn value_scalars<'a>(
        &'a self,
        slot: GcSlot,
        inline: &'a mut u64,
    ) -> Result<&'a [u64], GcError> {
        if let Some((_, payload)) = slot.inline_parts() {
            let Some(bits) = payload else { return Ok(&[]) };
            *inline = bits;
            return Ok(slice::from_ref(inline));
        }
        // SAFETY: the caller establishes the same object lifetime as `scalars`.
        unsafe { self.scalars(slot) }
    }

    /// Replace one traced edge and record its owner before the next safepoint.
    ///
    /// # Safety
    /// A parent object must be live and owned by this heap. A child must meet
    /// `alloc`'s edge contract. Null and inline parents return an error.
    pub(super) unsafe fn set_ref(
        &mut self,
        parent: GcSlot,
        index: usize,
        child: GcSlot,
    ) -> Result<(), GcError> {
        let ptr = parent.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: caller established ownership/liveness; the heap borrow is exclusive.
        unsafe {
            ptr.set_ref(index, child)?;
            self.dirty.store(ptr, None);
        }
        Ok(())
    }

    /// # Safety
    /// Object slots must be live in this heap or leased immutable literals.
    /// Null and immutable values return an error.
    pub(super) unsafe fn set_scalar(
        &mut self,
        parent: GcSlot,
        index: usize,
        bits: u64,
    ) -> Result<(), GcError> {
        // SAFETY: the word is local and the caller establishes liveness.
        unsafe { self.set_scalars(parent, index, slice::from_ref(&bits)) }
    }

    /// Validate the whole scalar span before committing any component.
    ///
    /// # Safety
    /// The parent must satisfy `set_scalar`'s lifetime contract. The input
    /// words must be disjoint from the destination and match its layout.
    #[inline]
    pub(super) unsafe fn set_scalars(
        &mut self,
        parent: GcSlot,
        index: usize,
        words: &[u64],
    ) -> Result<(), GcError> {
        let ptr = parent.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established liveness and the borrow excludes GC.
        unsafe { ptr.set_scalars(index, words) }
    }

    /// Register an external root for an internal reference.
    ///
    /// # Safety
    /// An object slot must refer to its original live object in this heap or
    /// a literal leased while this root is usable. Null returns an error.
    pub(super) unsafe fn root(&mut self, slot: GcSlot) -> Result<Root, GcError> {
        self.check_quarantine()?;
        if slot.is_null() {
            return Err(GcError::InvalidSlot);
        }
        self.roots.insert(slot)
    }

    /// Checked host ingress: reject another heap's token before resolving its
    /// index/generation. Keep the lease or another root live across safepoints
    /// at which the resulting slot is still needed.
    pub(super) fn root_slot(&self, root: &Root) -> Result<GcSlot, GcError> {
        self.check_quarantine()?;
        self.roots.resolve(root)
    }

    pub(super) fn check_quarantine(&self) -> Result<(), GcError> {
        if self.quarantined {
            return Err(GcError::NativeFinalizerPanicked);
        }
        Ok(())
    }

    pub(super) fn reserve_static_roots(&mut self, count: usize) -> Result<(), GcError> {
        assert!(count >= self.static_roots.len());
        self.static_roots
            .try_reserve(count - self.static_roots.len())
            .map_err(|_| GcError::AllocationFailure)
    }

    pub(super) fn commit_static_roots(&mut self, count: usize) {
        assert!((self.static_roots.len()..=self.static_roots.capacity()).contains(&count));
        self.static_roots.resize(count, GcSlot::NULL);
    }

    /// The actor admits the complete static prefix before running any body.
    /// Only a successful reference initialization or store writes a non-null
    /// slot. Read it again from a fresh base after every stateful transfer.
    pub(super) fn static_root_bank(&self) -> *const GcSlot {
        self.static_roots.as_ptr()
    }

    pub(super) fn static_root(&self, slot: u32) -> GcSlot {
        self.static_roots[slot as usize]
    }

    /// # Safety
    /// Object slots must be live in this heap or literals leased by its lineage.
    pub(super) unsafe fn set_static_root(&mut self, slot: u32, value: GcSlot) {
        self.static_roots[slot as usize] = value;
    }

    /// Checkpoint for a nested temporary-root scope.
    pub(super) fn scoped_base(&self) -> usize {
        self.scoped.len()
    }

    pub(super) fn has_scoped_slot(&self) -> bool {
        self.scoped.len() < self.scoped.capacity()
    }

    /// Append empty, GC-visible slots without leasing a `RootSlab` entry.
    #[inline]
    pub(super) fn scoped_reserve(&mut self, count: usize) -> Result<usize, GcError> {
        self.check_quarantine()?;
        let base = self.scoped_base();
        self.scoped
            .try_reserve(count)
            .map_err(|_| GcError::AllocationFailure)?;
        self.scoped.resize(base + count, GcSlot::NULL);
        Ok(base)
    }

    /// Read an entry from a still-active scope. A copy is not itself a root.
    pub(super) fn scoped_slot(&self, index: usize) -> GcSlot {
        self.scoped[index]
    }

    /// # Safety
    /// Object slots must be live in this heap or immutable literals leased
    /// for as long as this entry can be visited.
    pub(super) unsafe fn scoped_set(&mut self, index: usize, slot: GcSlot) {
        self.scoped[index] = slot;
    }

    pub(super) fn scoped_truncate(&mut self, base: usize) {
        debug_assert!(base <= self.scoped_base());
        self.scoped.truncate(base);
    }

    pub(super) fn with_scope<R>(&mut self, run: impl FnOnce(&mut HandleScope<'_>) -> R) -> R {
        let base = self.scoped_base();
        run(&mut HandleScope { heap: self, base })
    }

    #[cfg(test)]
    pub(super) fn set_min_gc_threshold(&mut self, threshold: usize) {
        self.min_threshold = threshold;
        self.next_threshold = threshold;
        self.update_threshold();
    }

    #[cfg(test)]
    pub(super) fn collect_after_next_allocation(&mut self) {
        self.next_threshold = self.live_bytes.saturating_add(1);
    }

    #[cfg(test)]
    pub(super) fn collection_due(&self) -> bool {
        self.collection_due_for(0)
    }

    /// Pace ordinary safepoints independently of the hard allocation limit.
    /// A known allocation also triggers collection if reclamation could let it fit.
    pub(super) fn collection_due_for(&self, upcoming_bytes: usize) -> bool {
        if self.quarantined {
            return true;
        }
        if upcoming_bytes > self.max_live_bytes {
            return false;
        }
        self.dirty.full_required
            || self.live_bytes.saturating_add(upcoming_bytes) >= self.next_threshold
            || upcoming_bytes > self.max_live_bytes - self.live_bytes
    }

    #[cfg(feature = "gc-stress")]
    pub(super) fn stress_collection_due(&mut self, upcoming_bytes: usize) -> bool {
        let admissible = !self.quarantined && upcoming_bytes <= self.max_live_bytes;
        self.stress
            .as_mut()
            .is_some_and(|stress| stress.poll(admissible))
    }

    /// # Safety
    /// Each VM object root must point to its original live object in this heap
    /// or a leased immutable literal. The slice must cover all VM refs needed after
    /// this safepoint unless they are reachable through another root. Inactive
    /// or uninitialized bank entries must not be part of the slice. Call
    /// `collect_with_weak` instead if raw weak keys will be used after this GC.
    pub(super) unsafe fn collect(&mut self, vm_roots: &[GcSlot]) -> Result<(), GcError> {
        // SAFETY: same safepoint contract as collect_with_weak.
        unsafe { self.collect_with_weak(vm_roots, |_| {}) }
    }

    /// Trace roots, then process weak entries while even unmarked objects are
    /// still readable. Only after the callback returns may storage be recycled.
    /// A finalizer panic is reported after sweep and quarantines the heap.
    ///
    /// # Safety
    /// `vm_roots` must satisfy `collect`'s safepoint contract. When invoked, the
    /// callback must prune all unmarked raw keys, even if collection ultimately
    /// reports a finalizer error. Every key must have been live when registered
    /// and survived every intervening sweep.
    pub(super) unsafe fn collect_with_weak(
        &mut self,
        vm_roots: &[GcSlot],
        prune: impl FnOnce(&Marked<'_>),
    ) -> Result<(), GcError> {
        self.check_quarantine()?;
        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let start = Instant::now();
        #[cfg(feature = "gc-stats")]
        let before = {
            // A failed trace or unwinding callback has no committed sample.
            self.metrics.roots = 0;
            self.metrics.edges = 0;
            self.metrics.revisited = 0;
            self.live_bytes
        };
        self.roots.drain_releases();
        self.classes.commit_allocations();
        #[cfg(any(test, feature = "gc-stress"))]
        // SAFETY: the same published roots and stopped heap as the trace.
        let graph = unsafe { self.snapshot(vm_roots)? };
        let mut cycle = MarkCycle {
            heap: self,
            finished: false,
        };
        // SAFETY: VM roots are validated by the caller and other root sources
        // are established by their registration contracts.
        unsafe { cycle.mark(vm_roots)? };
        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let end_mark = Instant::now();
        let mut marked = Marked { heap: cycle.heap };
        prune(&marked);
        // SAFETY: marking completed and no allocations have been reclaimed.
        // Keep this after the external callback so a panic there cannot delete
        // diagnostic records on a cycle which never sweeps.
        unsafe { marked.prune_weak() };
        // A destructor failure is reported after reclamation, not as an
        // aborted mark: weak entries are already pruned and Drop is irreversible.
        cycle.heap.quarantined = cycle.heap.finalize_native(false);
        #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
        let sweep = Instant::now();
        #[cfg(all(feature = "gc-stats", feature = "jit-dump"))]
        cycle.heap.census();
        cycle.heap.sweep();
        cycle.heap.literals.sweep();
        cycle.finished = true;
        #[cfg(any(test, feature = "gc-stress"))]
        if let Some(graph) = graph {
            // SAFETY: no allocation or address reuse since the snapshot.
            unsafe { graph.check(cycle.heap, true) };
        }
        #[cfg(feature = "jit-dump")]
        jit_metrics::collected(start, end_mark, sweep, vm_roots.len());
        #[cfg(feature = "gc-stats")]
        cycle.heap.record_full(before, start, end_mark, sweep);
        cycle.heap.check_quarantine()
    }

    fn sweep(&mut self) {
        self.dirty.consume_full();
        let reserved_bytes = self
            .reserved_string
            .map_or(0, |(_, class)| SLOT_SIZES[class]);
        let small_bytes =
            self.classes.sweep(self.pool.as_ref(), self.reserved_string) - reserved_bytes;
        let mut individual_bytes = 0;
        self.individual.retain(|block| {
            // SAFETY: this entry owns an initialized individual object.
            let keep = unsafe {
                block
                    .object_ptr()
                    .sweep_individual(self.dirty.full_required)
            };
            if keep {
                individual_bytes += block.size();
            }
            keep
        });
        self.dirty.full_required = false;
        self.live_bytes = small_bytes + individual_bytes;
        self.update_threshold();
        #[cfg(feature = "jit-dump")]
        jit_metrics::retained(
            self.live_bytes,
            reserved_bytes,
            self.classes.attached_bytes() + individual_bytes,
        );
    }

    fn update_threshold(&mut self) {
        let twice = self.live_bytes.saturating_mul(2);
        let target = twice.max(self.min_threshold);
        // On an unlimited heap, avoid shrinking immediately after a modest
        // fall in live data. Keep at most one extra live set, capped at the
        // minimum heap target. A larger fall resets the target in one sweep.
        let upper = twice.saturating_add(self.live_bytes.min(self.min_threshold));
        if self.max_live_bytes != usize::MAX || !(target..=upper).contains(&self.next_threshold) {
            self.next_threshold = target;
        }
    }
}

/// View of liveness at the weak-processing boundary, before reclamation.
pub(super) struct Marked<'a> {
    heap: &'a mut GcHeap,
}

impl Marked<'_> {
    /// # Safety
    /// All live objects have been marked, and no allocation has been reclaimed.
    unsafe fn prune_weak(&mut self) {
        unsafe {
            self.heap.callables.prune_marked();
            self.heap.futures.prune_marked();
            self.heap.structure_origins.prune_marked();
        }
    }

    /// # Safety
    /// Object slots must designate original objects in this heap, still
    /// allocated at this callback (not necessarily marked), or leased literals.
    /// Null and inline slots return false.
    #[cfg(test)]
    pub(super) unsafe fn is_marked(&self, slot: GcSlot) -> bool {
        // SAFETY: the caller establishes ownership and the object hasn't been swept.
        slot.ptr().is_some_and(|ptr| unsafe { ptr.is_marked() })
    }

    /// # Safety
    /// An object slot must designate its original object in this heap, still
    /// allocated at this callback. Null returns an error.
    #[cfg(test)]
    unsafe fn layout_tag(&self, slot: GcSlot) -> Result<u16, GcError> {
        // SAFETY: even unmarked objects are still allocated at this callback.
        unsafe { self.heap.layout_tag(slot) }
    }
}

struct MarkCycle<'a> {
    heap: &'a mut GcHeap,
    finished: bool,
}

impl MarkCycle<'_> {
    unsafe fn mark(&mut self, vm_roots: &[GcSlot]) -> Result<(), GcError> {
        let mut gray = Vec::new();
        // A failed mark or panicking weak callback left all owners intact.
        let callables = &mut self.heap.callables;
        callables.begin_mark();
        let literals = &mut self.heap.literals;
        #[cfg(test)]
        let fail_mark_growth = mem::take(&mut self.heap.fail_mark_growth);
        let roots = vm_roots
            .iter()
            .chain(&self.heap.scoped)
            .chain(&self.heap.static_roots)
            .copied()
            .chain(self.heap.roots.slots());
        #[cfg(feature = "gc-stats")]
        let roots = roots.inspect(|_| self.heap.metrics.roots += 1);
        for ptr in roots.filter_map(GcSlot::ptr) {
            // SAFETY: explicit and registered roots are live in this heap.
            unsafe { Self::visit(&mut gray, callables, literals, ptr)? };
            #[cfg(test)]
            if fail_mark_growth && !gray.is_empty() {
                return Err(GcError::AllocationFailure);
            }
        }
        #[cfg(feature = "gc-stats")]
        {
            self.heap.metrics.roots_end = Some(Instant::now());
        }
        #[cfg(feature = "jit-dump")]
        let (mut traced, mut slots) = (0, 0);
        while let Some(ptr) = gray.pop() {
            #[cfg(feature = "jit-dump")]
            {
                traced += 1;
            }
            // SAFETY: gray objects live through tracing and all reported edges
            // were admitted to this heap. Marking only touches disjoint headers
            // and bitmaps, not the tails or payload lent to the visitor.
            unsafe {
                ptr.visit_edges(&mut |edges| {
                    #[cfg(feature = "jit-dump")]
                    {
                        slots += edges.len();
                    }
                    #[cfg(feature = "gc-stats")]
                    {
                        self.heap.metrics.edges += edges.len();
                        #[cfg(feature = "jit-dump")]
                        if ptr.is_old() {
                            self.heap.metrics.revisited += edges.len();
                        }
                    }
                    // Inline enums and vacant slots have no tracing work.
                    for edge in edges.iter().copied().filter_map(GcSlot::ptr) {
                        Self::visit(&mut gray, callables, literals, edge)?;
                    }
                    Ok(())
                })?;
            }
        }
        #[cfg(feature = "jit-dump")]
        jit_metrics::traced(traced, slots);
        Ok(())
    }

    #[inline(always)]
    unsafe fn visit(
        gray: &mut Vec<GcPtr>,
        callables: &mut CallableTable,
        literals: &mut strings::LoadedLiterals,
        ptr: GcPtr,
    ) -> Result<(), GcError> {
        // SAFETY: the object is live in the paused heap or an immutable lease.
        if unsafe { ptr.is_immortal() } {
            literals.mark(ptr);
        } else if unsafe { ptr.mark(callables) } {
            gray.try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
            gray.push(ptr);
        }
        Ok(())
    }
}

impl Drop for MarkCycle<'_> {
    fn drop(&mut self) {
        if !self.finished {
            // On allocation failure or a panicking weak callback, no object was freed.
            self.heap.classes.clear_marks();
            self.heap.literals.clear_marks();
            for block in &self.heap.individual {
                // SAFETY: this entry still owns its initialized individual object.
                unsafe { block.object_ptr().clear_individual_mark() };
            }
        }
    }
}

/// Temporary roots scoped to a closure. Nesting (and unwinding) releases only
/// roots added by the scope being exited.
pub(super) struct HandleScope<'a> {
    heap: &'a mut GcHeap,
    base: usize,
}

impl HandleScope<'_> {
    /// # Safety
    /// Object slots must refer to their original live objects in this heap.
    unsafe fn keep(&mut self, slot: GcSlot) -> Result<(), GcError> {
        if slot.ptr().is_some() {
            let index = self.heap.scoped_reserve(1)?;
            // SAFETY: the caller established liveness in this heap.
            unsafe { self.heap.scoped_set(index, slot) };
        }
        Ok(())
    }

    /// Allocate and automatically root the result in this scope.
    ///
    /// # Safety
    /// `refs` must meet the edge contract of `GcHeap::alloc`.
    #[cfg(test)]
    unsafe fn alloc(
        &mut self,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        let index = self.heap.scoped_reserve(1)?;
        // SAFETY: the caller establishes the provenance of refs.
        match unsafe { self.heap.alloc(tag, refs, scalars) } {
            Ok(slot) => {
                // SAFETY: the allocation is new and owned by this heap.
                unsafe { self.heap.scoped_set(index, slot) };
                Ok(slot)
            }
            Err(error) => {
                self.heap.scoped_truncate(index);
                Err(error)
            }
        }
    }

    #[cfg(test)]
    fn with_scope<R>(&mut self, run: impl FnOnce(&mut HandleScope<'_>) -> R) -> R {
        self.heap.with_scope(run)
    }

    /// # Safety
    /// `vm_roots` must satisfy the same contract as `GcHeap::collect`.
    #[cfg(test)]
    unsafe fn collect(&mut self, vm_roots: &[GcSlot]) -> Result<(), GcError> {
        // SAFETY: same contract; this caller has no raw weak keys to prune.
        unsafe { self.collect_with_weak(vm_roots, |_| {}) }
    }

    /// Run a safepoint without releasing this scope's temporary roots.
    ///
    /// # Safety
    /// `vm_roots` and `prune` must satisfy `GcHeap::collect_with_weak`.
    #[cfg(test)]
    pub(super) unsafe fn collect_with_weak(
        &mut self,
        vm_roots: &[GcSlot],
        prune: impl FnOnce(&Marked<'_>),
    ) -> Result<(), GcError> {
        // SAFETY: the scope's roots supplement, but do not validate, vm_roots.
        unsafe { self.heap.collect_with_weak(vm_roots, prune) }
    }
}

impl Drop for HandleScope<'_> {
    fn drop(&mut self) {
        self.heap.scoped_truncate(self.base);
    }
}
