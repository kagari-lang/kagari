//! Standalone, nonmoving, stop-the-world heap for managed objects.
//!
//! Internal slots are addresses, not handles. Only the verified reference bank,
//! admitted object edges, and registered scopes/roots may supply slots at
//! safepoints. Inactive scratch entries and other copies may become stale;
//! a recycled address or non-null slot does not prove liveness or ownership.

use core::{error::Error, fmt};
use std::{alloc::Layout, slice, sync::Arc};

use crate::{code::CodeLease, host::HostHandle};

#[cfg(test)]
use std::mem;

use self::{
    callables::{Callable, CallableTable, NAMED_CALLABLE_TAG, read_named},
    error_origins::{ErrorOrigins, ErrorTrace},
    futures::FutureTable,
    page::{Classes, PagePool, SLOT_SIZES},
    roots::{Root, RootSlab},
    storage::{Block, GcPtr, HOST_PROXY_LAYOUT, ObjectLayout, StringBuilder},
    structure_origins::StructureOrigins,
};

pub(super) mod callables;
pub(crate) mod error_origins;
mod futures;
pub(super) mod index_scratch;
pub(super) mod page;
pub(super) mod repeat;
pub(super) mod roots;
pub(super) mod storage;
pub(super) mod string_scratch;
pub(super) mod strings;
mod structure_origins;

#[cfg(test)]
mod tests;

const MIN_THRESHOLD: usize = 256 * 1024;

struct PendingScratchCharge<'a> {
    heap: &'a mut GcHeap,
    bytes: usize,
}

impl PendingScratchCharge<'_> {
    fn keep(mut self) {
        self.bytes = 0;
    }
}

impl Drop for PendingScratchCharge<'_> {
    fn drop(&mut self) {
        self.heap.refund_scoped_scratch(self.bytes);
    }
}

fn object_storage_bytes(layout: Layout, class: Option<usize>) -> usize {
    class.map_or(layout.size(), |index| SLOT_SIZES[index])
}

/// A nullable, provenance-bearing entry in the internal reference bank or an
/// object's traced tail. Copying or comparing a slot neither roots it nor
/// validates it for a later safepoint.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub(super) struct GcSlot(Option<GcPtr>);

impl GcSlot {
    pub(super) const NULL: Self = Self(None);

    pub(super) fn is_null(self) -> bool {
        self.0.is_none()
    }
}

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
    callables: CallableTable,
    error_origins: ErrorOrigins,
    futures: FutureTable,
    structure_origins: StructureOrigins,
    classes: Classes,
    reserved_string: Option<(GcPtr, usize)>,
    individual: Vec<Block>,
    pool: Option<PagePool>,
    roots: RootSlab,
    scoped: Vec<GcSlot>,
    static_roots: Vec<GcSlot>,
    finalizers: Vec<GcPtr>,
    quarantined: bool,
    live_bytes: usize,
    scoped_scratch_bytes: usize,
    max_live_bytes: usize,
    min_threshold: usize,
    next_threshold: usize,
    #[cfg(test)]
    pub(super) fail_mark_growth: bool,
    #[cfg(test)]
    pub(super) fail_object_allocation: bool,
    #[cfg(test)]
    pub(super) fail_lane_allocation_at: Option<usize>,
}

impl Default for GcHeap {
    fn default() -> Self {
        Self::with_limit(usize::MAX)
    }
}

impl GcHeap {
    pub(super) fn with_limit(max_live_bytes: usize) -> Self {
        Self {
            callables: CallableTable::default(),
            error_origins: ErrorOrigins::default(),
            futures: FutureTable::default(),
            structure_origins: StructureOrigins::default(),
            classes: Classes::default(),
            reserved_string: None,
            individual: Vec::new(),
            pool: None,
            roots: RootSlab::default(),
            scoped: Vec::new(),
            static_roots: Vec::new(),
            finalizers: Vec::new(),
            quarantined: false,
            live_bytes: 0,
            scoped_scratch_bytes: 0,
            max_live_bytes,
            min_threshold: MIN_THRESHOLD,
            next_threshold: MIN_THRESHOLD,
            #[cfg(test)]
            fail_mark_growth: false,
            #[cfg(test)]
            fail_object_allocation: false,
            #[cfg(test)]
            fail_lane_allocation_at: None,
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
        Ok(GcSlot(Some(ptr)))
    }

    /// Read the capability only from a managed Host proxy. This does not
    /// validate its authority, generation, or permission against the HostStore.
    ///
    /// # Safety
    /// `slot` must be null, a live object of this heap, or a leased immutable
    /// literal. Null and all other object kinds return `None`.
    pub(super) unsafe fn host_handle(&self, slot: GcSlot) -> Option<HostHandle> {
        // SAFETY: the caller keeps the non-null object live and readable.
        unsafe { slot.0?.host_handle() }
    }

    /// Allocate an unrooted object with typed reference and scalar tails.
    /// Allocation does not run GC. To use the result after a safepoint, keep it
    /// reachable through a supplied root, a scope, or a live object edge.
    ///
    /// # Safety
    /// Every non-null entry in `refs` must point to its original live object in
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
        // SAFETY: caller establishes the edge contract. Nothing can observe
        // the fresh object before the semantic flag is set.
        let slot = unsafe { self.alloc(0, refs, scalars) }?;
        unsafe { slot.0.expect("allocated tuple").seal_tuple() };
        Ok(slot)
    }

    /// Inspect tuple membership only, not the edges of other managed objects.
    ///
    /// # Safety
    /// `slot` must be null, live in this heap, or a leased immutable literal.
    pub(super) unsafe fn tuple_refs(&self, slot: GcSlot) -> Option<&[GcSlot]> {
        let ptr = slot.0?;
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
            slot.0
                .expect("allocated interface box")
                .seal_interface(application)
        };
        Ok(slot)
    }

    /// # Safety
    /// A non-null `slot` must be live in this heap or a leased literal. The
    /// recovered edge is not a root by itself.
    pub(super) unsafe fn interface(&self, slot: GcSlot) -> Option<(u32, InterfaceReceiver)> {
        // SAFETY: the caller keeps any non-null slot live and readable.
        unsafe { slot.0?.interface() }
    }

    /// Allocate typed capture tails and register their actor-local code lease.
    /// Neither allocation nor metadata registration can collect.
    ///
    /// # Safety
    /// The capture slices must be exact for `target`, with reference liveness
    /// as in `alloc`. The caller roots the result before the next safepoint.
    pub(super) unsafe fn alloc_callable(
        &mut self,
        target: Callable<Arc<CodeLease>>,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        match target {
            Callable::Named(function) => {
                debug_assert!(refs.is_empty() && scalars.is_empty());
                self.alloc_leaf(NAMED_CALLABLE_TAG, &[function.index() as u64])
            }
            Callable::Generated { lease, body } => {
                self.callables.reserve()?;
                // SAFETY: the caller establishes capture liveness and ownership.
                let slot = unsafe { self.alloc(0, refs, scalars) }?;
                self.callables.insert_new(slot, lease, body);
                Ok(slot)
            }
        }
    }

    /// # Safety
    /// `slot` must be null or name a live, correctly typed callable in this heap.
    pub(super) unsafe fn callable(&self, slot: GcSlot) -> Option<Callable<&Arc<CodeLease>>> {
        // SAFETY: the caller keeps the object live and readable.
        unsafe { read_named(slot) }
            .map(Callable::Named)
            .or_else(|| self.callables.get(slot))
    }

    /// Allocate a reporting object and register its detached trace before it
    /// can escape. No weak key is installed if allocation fails.
    ///
    /// # Safety
    /// `refs` must meet the `alloc` contract. `tag` must select the verified
    /// reporting variant of this object's exact layout.
    pub(super) unsafe fn alloc_with_error_trace(
        &mut self,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
        trace: Arc<ErrorTrace>,
    ) -> Result<GcSlot, GcError> {
        self.error_origins.reserve()?;
        // SAFETY: the caller validates the staged edges as for `alloc`.
        let slot = unsafe { self.alloc(tag, refs, scalars) }?;
        self.error_origins.insert_new(slot, trace);
        Ok(slot)
    }

    /// # Safety
    /// Both slots must be live objects of this heap, already checked to be the
    /// actual reporting variants of their respective exact Result types.
    pub(super) unsafe fn transfer_error_trace(
        &mut self,
        original: GcSlot,
        replacement: GcSlot,
    ) -> Result<(), GcError> {
        self.error_origins.transfer(original, replacement)
    }

    /// # Safety
    /// `slot` must refer to its original live object in this heap.
    pub(super) unsafe fn error_trace(&self, slot: GcSlot) -> Option<&Arc<ErrorTrace>> {
        self.error_origins.trace(slot)
    }

    #[cfg(test)]
    pub(super) fn error_trace_count(&self) -> usize {
        self.error_origins.len()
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
        Ok(GcSlot(Some(ptr)))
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
        Ok((ptr, large))
    }

    /// Publish a complete, flat UTF-8 allocation as a collectible leaf.
    /// Allocation and publication do not collect; the caller roots the result.
    pub(super) fn finish_string(&mut self, builder: StringBuilder) -> Result<GcSlot, GcError> {
        self.publish_individual(builder.finish(false))
    }

    // Takes an already initialized individual block. If reservation fails,
    // dropping the still-unpublished block releases the allocation.
    fn publish_individual(&mut self, block: Block) -> Result<GcSlot, GcError> {
        self.check_quarantine()?;
        let live_bytes = self.admit_bytes(block.size())?;
        self.individual
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)?;
        let slot = GcSlot(Some(block.object_ptr()));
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

    fn charge_scoped_scratch(&mut self, bytes: usize) -> Result<PendingScratchCharge<'_>, GcError> {
        self.check_quarantine()?;
        self.live_bytes = self.admit_bytes(bytes)?;
        self.scoped_scratch_bytes += bytes;
        Ok(PendingScratchCharge { heap: self, bytes })
    }

    fn refund_scoped_scratch(&mut self, bytes: usize) {
        self.scoped_scratch_bytes -= bytes;
        self.live_bytes -= bytes;
        if bytes != 0 {
            // A sweep inside a large scratch scope may have raised the threshold.
            self.next_threshold = self.next_threshold.min(self.paced_threshold());
        }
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
    /// `slot` must be live in this heap or a leased immutable literal.
    pub(super) unsafe fn string(&self, slot: GcSlot) -> Result<&str, GcError> {
        let ptr = slot.0.ok_or(GcError::InvalidSlot)?;
        // SAFETY: liveness is established by the caller; the borrow excludes GC.
        unsafe { ptr.string() }
    }

    /// # Safety
    /// A non-null `slot` must refer to its original, currently live object in
    /// this heap. Null returns an error.
    pub(super) unsafe fn layout_tag(&self, slot: GcSlot) -> Result<u16, GcError> {
        let ptr = slot.0.ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established ownership and liveness.
        Ok(unsafe { ptr.tag() })
    }

    /// Borrow the inline reference tail, not the full graph edges of a Native
    /// payload. Use `visit_edges` for graph walks. A copied edge is not a root.
    ///
    /// # Safety
    /// `slot` must be null, an original live object in this heap, or a leased
    /// immutable literal kept alive through the borrow. Null returns an error.
    pub(super) unsafe fn refs(&self, slot: GcSlot) -> Result<&[GcSlot], GcError> {
        let ptr = slot.0.ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established liveness, and the borrow excludes mutation/GC.
        Ok(unsafe { ptr.refs() })
    }

    /// Visit all immediate GC edges, including those of a Native payload.
    ///
    /// # Safety
    /// `slot` must be non-null and designate its original live object in this
    /// heap or a leased immutable literal. The visitor must not reenter the heap.
    pub(super) unsafe fn visit_edges(
        &self,
        slot: GcSlot,
        visit: &mut impl FnMut(&[GcSlot]) -> Result<(), GcError>,
    ) -> Result<(), GcError> {
        let ptr = slot.0.ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller keeps the object live and the heap is shared.
        unsafe { ptr.visit_edges(visit) }
    }

    /// Borrow the inline scalar tail (including cold Future captures) for
    /// this shared heap borrow.
    ///
    /// # Safety
    /// A non-null `slot` must refer to its original, currently live object in
    /// this heap. Null returns an error.
    pub(super) unsafe fn scalars(&self, slot: GcSlot) -> Result<&[u64], GcError> {
        let ptr = slot.0.ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established liveness, and the borrow excludes mutation/GC.
        Ok(unsafe { ptr.scalars() })
    }

    /// Replace one traced edge. The STW collector needs no write barrier.
    ///
    /// # Safety
    /// `parent` must be owned by this heap. A non-null child must be live in
    /// this heap or a leased immutable literal. A null parent returns an error.
    pub(super) unsafe fn set_ref(
        &mut self,
        parent: GcSlot,
        index: usize,
        child: GcSlot,
    ) -> Result<(), GcError> {
        let ptr = parent.0.ok_or(GcError::InvalidSlot)?;
        // SAFETY: caller established ownership/liveness; the heap borrow is exclusive.
        unsafe { ptr.set_ref(index, child) }
    }

    /// # Safety
    /// `parent` must refer to an original live object owned by this heap or to
    /// a leased immutable literal. Immutable objects return an error.
    pub(super) unsafe fn set_scalar(
        &mut self,
        parent: GcSlot,
        index: usize,
        bits: u64,
    ) -> Result<(), GcError> {
        let ptr = parent.0.ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established liveness and the borrow excludes GC.
        unsafe { ptr.set_scalar(index, bits) }
    }

    /// Register an external root for an internal reference.
    ///
    /// # Safety
    /// A non-null `slot` must refer to its original live object in this heap or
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

    pub(super) fn static_root(&self, slot: u32) -> GcSlot {
        self.static_roots[slot as usize]
    }

    /// # Safety
    /// The reference must be live in this heap or a literal leased by its lineage.
    pub(super) unsafe fn set_static_root(&mut self, slot: u32, value: GcSlot) {
        self.static_roots[slot as usize] = value;
    }

    /// Checkpoint for a nested temporary-root scope.
    pub(super) fn scoped_base(&self) -> usize {
        self.scoped.len()
    }

    /// Append empty, GC-visible slots without leasing a `RootSlab` entry.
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
    /// `slot` must be null, originally live in this heap, or an immutable
    /// literal leased for as long as this entry can be visited.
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
        self.live_bytes.saturating_add(upcoming_bytes) >= self.next_threshold
            || upcoming_bytes > self.max_live_bytes - self.live_bytes
    }

    /// # Safety
    /// Each non-null VM root must point to its original live object in this heap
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
        self.roots.drain_releases();
        let mut cycle = MarkCycle {
            heap: self,
            finished: false,
        };
        // SAFETY: VM roots are validated by the caller and other root sources
        // are established by their registration contracts.
        unsafe { cycle.mark(vm_roots)? };
        let mut marked = Marked { heap: cycle.heap };
        prune(&marked);
        // SAFETY: marking completed and no allocations have been reclaimed.
        // Keep this after the external callback so a panic there cannot delete
        // diagnostic records on a cycle which never sweeps.
        unsafe { marked.prune_weak() };
        // A destructor failure is reported after reclamation, not as an
        // aborted mark: weak entries are already pruned and Drop is irreversible.
        let (panicked, native_bytes) = cycle.heap.finalize_native(false);
        cycle.heap.quarantined = panicked;
        cycle.heap.sweep(native_bytes);
        cycle.finished = true;
        cycle.heap.check_quarantine()
    }

    fn sweep(&mut self, native_bytes: usize) {
        let reserved_bytes = self.reserved_string.map_or(0, |(ptr, class)| {
            // SAFETY: the private string scope still owns this page slot.
            unsafe { ptr.keep_reserved_page_slot() };
            SLOT_SIZES[class]
        });
        let small_bytes = self.classes.sweep(self.pool.as_ref()) - reserved_bytes;
        let mut individual_bytes = 0;
        self.individual.retain(|block| {
            // SAFETY: this entry owns an initialized individual object.
            let keep = unsafe { block.object_ptr().sweep_individual() };
            if keep {
                individual_bytes += block.size();
            }
            keep
        });
        // Active non-traced scratch is still live even if a callback triggered this sweep.
        self.live_bytes = small_bytes + individual_bytes + native_bytes + self.scoped_scratch_bytes;
        self.update_threshold();
    }

    fn update_threshold(&mut self) {
        self.next_threshold = self.paced_threshold();
    }

    fn paced_threshold(&self) -> usize {
        self.live_bytes.saturating_mul(2).max(self.min_threshold)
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
            self.heap.error_origins.prune_marked();
            self.heap.futures.prune_marked();
            self.heap.structure_origins.prune_marked();
        }
    }

    /// # Safety
    /// A non-null `slot` must designate its original object in this heap, still
    /// allocated at this callback (it need not be marked), or a leased literal.
    /// Null returns false.
    #[cfg(test)]
    pub(super) unsafe fn is_marked(&self, slot: GcSlot) -> bool {
        // SAFETY: the caller establishes ownership and the object hasn't been swept.
        slot.0.is_some_and(|ptr| unsafe { ptr.is_marked() })
    }

    /// # Safety
    /// A non-null `slot` must designate its original object in this heap, still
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
        #[cfg(test)]
        let fail_mark_growth = mem::take(&mut self.heap.fail_mark_growth);
        let roots = vm_roots
            .iter()
            .chain(&self.heap.scoped)
            .chain(&self.heap.static_roots)
            .copied()
            .chain(self.heap.roots.slots());
        for slot in roots {
            // SAFETY: explicit and registered roots are live in this heap.
            unsafe { Self::visit(&mut gray, slot)? };
            #[cfg(test)]
            if fail_mark_growth && !gray.is_empty() {
                return Err(GcError::AllocationFailure);
            }
        }
        while let Some(ptr) = gray.pop() {
            // SAFETY: gray objects live through tracing and all reported edges
            // were admitted to this heap. Marking only touches disjoint headers
            // and bitmaps, not the tails or payload lent to the visitor.
            unsafe {
                ptr.visit_edges(&mut |edges| {
                    for &slot in edges {
                        Self::visit(&mut gray, slot)?;
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    unsafe fn visit(gray: &mut Vec<GcPtr>, slot: GcSlot) -> Result<(), GcError> {
        let Some(ptr) = slot.0 else { return Ok(()) };
        // SAFETY: the object is live in the paused heap or an immutable lease.
        if unsafe { ptr.mark() } {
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
    /// Each non-null `slot` must refer to its original live object in this heap.
    unsafe fn keep(&mut self, slot: GcSlot) -> Result<(), GcError> {
        if !slot.is_null() {
            let index = self.heap.scoped_reserve(1)?;
            // SAFETY: the caller established liveness in this heap.
            unsafe { self.heap.scoped_set(index, slot) };
        }
        Ok(())
    }

    /// Allocate and automatically root the result in this scope.
    ///
    /// # Safety
    /// Every non-null `refs` entry must refer to its original live object in
    /// this heap, as for `GcHeap::alloc`.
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
