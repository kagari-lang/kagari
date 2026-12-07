//! Standalone, nonmoving, stop-the-world heap for drop-free managed objects.
//!
//! Internal slots are addresses, not handles. Only the verified reference bank,
//! managed tails, and registered scopes/roots may supply slots at safepoints.
//! Inactive scratch entries and other copies may become stale; a recycled
//! address or a non-null slot is not evidence of liveness or heap ownership.

use core::{error::Error, fmt};
use std::sync::Arc;

#[cfg(test)]
use std::mem;

use self::{
    callables::{Callable, CallableTable},
    error_origins::{ErrorOrigins, ErrorTrace},
    page::{Classes, PagePool, SLOT_SIZES},
    roots::{Root, RootSlab},
    storage::{Block, GcPtr, ObjectLayout, StringBuilder},
};

pub(super) mod callables;
pub(super) mod error_origins;
pub(crate) mod page;
pub(super) mod repeat;
pub(crate) mod roots;
pub(super) mod storage;
pub(super) mod strings;

#[cfg(test)]
mod tests;

const MIN_THRESHOLD: usize = 256 * 1024;

/// A nullable, provenance-bearing entry in the internal reference bank or an
/// object's traced tail. Copying or comparing a slot neither roots it nor
/// validates it for a later safepoint.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub(crate) struct GcSlot(Option<GcPtr>);

impl GcSlot {
    pub(crate) const NULL: Self = Self(None);

    pub(crate) fn is_null(self) -> bool {
        self.0.is_none()
    }
}

const _: () = assert!(size_of::<GcSlot>() == size_of::<usize>());

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GcError {
    InvalidSlot,
    InvalidIndex,
    LayoutOverflow,
    AllocationFailure,
}

impl fmt::Display for GcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidSlot => "expected a non-null slot or a root owned by this heap",
            Self::InvalidIndex => "managed tail index out of bounds",
            Self::LayoutOverflow => "invalid or overflowing managed allocation layout",
            Self::AllocationFailure => "managed heap allocation failed",
        })
    }
}

impl Error for GcError {}

/// Owns object storage, external roots, and any active handle scopes. VM roots
/// are supplied as a borrowed slice at each safepoint, not registered here.
pub(crate) struct GcHeap {
    callables: CallableTable,
    error_origins: ErrorOrigins,
    classes: Classes,
    individual: Vec<Block>,
    pool: Option<PagePool>,
    roots: RootSlab,
    scoped: Vec<GcSlot>,
    static_roots: Vec<GcSlot>,
    live_bytes: usize,
    min_threshold: usize,
    next_threshold: usize,
    #[cfg(test)]
    pub(super) fail_mark_growth: bool,
    #[cfg(test)]
    pub(super) fail_object_allocation: bool,
}

impl Default for GcHeap {
    fn default() -> Self {
        Self {
            callables: CallableTable::default(),
            error_origins: ErrorOrigins::default(),
            classes: Classes::default(),
            individual: Vec::new(),
            pool: None,
            roots: RootSlab::default(),
            scoped: Vec::new(),
            static_roots: Vec::new(),
            live_bytes: 0,
            min_threshold: MIN_THRESHOLD,
            next_threshold: MIN_THRESHOLD,
            #[cfg(test)]
            fail_mark_growth: false,
            #[cfg(test)]
            fail_object_allocation: false,
        }
    }
}

impl GcHeap {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_page_pool(pool: PagePool) -> Self {
        Self {
            pool: Some(pool),
            ..Self::default()
        }
    }

    /// Allocate an unrooted leaf. Allocation never runs GC.
    pub(crate) fn alloc_leaf(&mut self, tag: u16, scalars: &[u64]) -> Result<GcSlot, GcError> {
        // SAFETY: a leaf has no edges to validate.
        unsafe { self.allocate(tag, &[], scalars, align_of::<u64>(), false) }
    }

    /// Allocate an unrooted object with typed reference and scalar tails.
    /// Allocation does not run GC. To use the result after a safepoint, keep it
    /// reachable through a supplied root, a scope, or a live object edge.
    ///
    /// # Safety
    /// Every non-null entry in `refs` must point to its original live object in
    /// this heap or to an immutable literal leased for the heap's use. Other
    /// cross-heap, reclaimed, or recycled pointers may not enter traced tails.
    pub(crate) unsafe fn alloc(
        &mut self,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        // SAFETY: the caller validates the traced edges.
        unsafe { self.allocate(tag, refs, scalars, align_of::<u64>(), false) }
    }

    /// Allocate an immutable interface box with one traced receiver edge. The
    /// application identifies a witness in this actor's lineage, not an image.
    ///
    /// # Safety
    /// `receiver` must be live and satisfy `alloc`'s edge contract.
    pub(super) unsafe fn alloc_interface(
        &mut self,
        application: u32,
        receiver: GcSlot,
    ) -> Result<GcSlot, GcError> {
        // SAFETY: the caller establishes receiver liveness and ownership.
        let slot = unsafe { self.alloc(0, &[receiver], &[]) }?;
        // SAFETY: the fresh one-ref box hasn't been published or collected.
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
    pub(super) unsafe fn interface(&self, slot: GcSlot) -> Option<(u32, GcSlot)> {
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
        target: Callable,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        self.callables.reserve()?;
        // SAFETY: the caller establishes capture liveness and ownership.
        let slot = unsafe { self.alloc(0, refs, scalars) }?;
        self.callables.insert_new(slot, target);
        Ok(slot)
    }

    /// # Safety
    /// `slot` must name a live original object in this heap or a leased literal.
    pub(super) unsafe fn callable(&self, slot: GcSlot) -> Option<&Callable> {
        self.callables.get(slot)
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

    /// As `alloc`, but the scalar tail has at least the requested alignment.
    ///
    /// # Safety
    /// Every non-null `refs` entry must point to its original live object in
    /// this heap, as for `alloc`.
    pub(crate) unsafe fn alloc_aligned(
        &mut self,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
        scalar_align: usize,
    ) -> Result<GcSlot, GcError> {
        // SAFETY: the caller validates the traced edges.
        unsafe { self.allocate(tag, refs, scalars, scalar_align, false) }
    }

    /// Allocate an immutable leaf retained for the lifetime of this heap.
    pub(crate) fn alloc_immortal(&mut self, tag: u16, scalars: &[u64]) -> Result<GcSlot, GcError> {
        // SAFETY: this immortal allocation is a leaf.
        unsafe { self.allocate(tag, &[], scalars, align_of::<u64>(), true) }
    }

    // Callers establish that refs are valid traced edges and immortal objects are leaves.
    unsafe fn allocate(
        &mut self,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
        scalar_align: usize,
        immortal: bool,
    ) -> Result<GcSlot, GcError> {
        let layout = ObjectLayout::new(refs.len(), scalars.len(), scalar_align)?;
        #[cfg(test)]
        if mem::take(&mut self.fail_object_allocation) {
            return Err(GcError::AllocationFailure);
        }
        let class = if immortal {
            None
        } else {
            Classes::class_for(layout.complete())
        };
        let bytes = class.map_or(layout.complete().size(), |index| SLOT_SIZES[index]);
        let live_bytes = self
            .live_bytes
            .checked_add(bytes)
            .ok_or(GcError::AllocationFailure)?;
        let (ptr, large) = if let Some(class) = class {
            let pool = self.pool.get_or_insert_with(PagePool::default);
            (self.classes.allocate(class, pool)?, false)
        } else {
            self.individual
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
            let block = Block::new(layout.complete())?;
            let ptr = block.object_ptr();
            self.individual.push(block);
            (ptr, !immortal)
        };
        // SAFETY: the new slot/block is exclusive, aligned, and fits this layout.
        unsafe { ptr.initialize(layout, tag, refs, scalars, large, immortal) };
        self.live_bytes = live_bytes;
        Ok(GcSlot(Some(ptr)))
    }

    /// Publish a complete, flat UTF-8 allocation as a collectible leaf.
    /// Allocation and publication do not collect; the caller roots the result.
    pub(super) fn finish_string(&mut self, builder: StringBuilder) -> Result<GcSlot, GcError> {
        self.publish_individual(builder.finish(false))
    }

    // Takes an already initialized individual block. If reservation fails,
    // dropping the still-unpublished block releases the allocation.
    fn publish_individual(&mut self, block: Block) -> Result<GcSlot, GcError> {
        let live_bytes = self
            .live_bytes
            .checked_add(block.size())
            .ok_or(GcError::AllocationFailure)?;
        self.individual
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)?;
        let slot = GcSlot(Some(block.object_ptr()));
        self.individual.push(block);
        self.live_bytes = live_bytes;
        Ok(slot)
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
    pub(crate) unsafe fn layout_tag(&self, slot: GcSlot) -> Result<u16, GcError> {
        let ptr = slot.0.ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established ownership and liveness.
        Ok(unsafe { ptr.tag() })
    }

    /// # Safety
    /// A non-null `slot` must refer to its original, currently live object in
    /// this heap. Null returns an error. A copied edge isn't itself a root.
    pub(crate) unsafe fn refs(&self, slot: GcSlot) -> Result<&[GcSlot], GcError> {
        let ptr = slot.0.ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established liveness, and the borrow excludes mutation/GC.
        Ok(unsafe { ptr.refs() })
    }

    /// # Safety
    /// A non-null `slot` must refer to its original, currently live object in
    /// this heap. Null returns an error.
    pub(crate) unsafe fn scalars(&self, slot: GcSlot) -> Result<&[u64], GcError> {
        let ptr = slot.0.ok_or(GcError::InvalidSlot)?;
        // SAFETY: the caller established liveness, and the borrow excludes mutation/GC.
        Ok(unsafe { ptr.scalars() })
    }

    /// Replace one traced edge. The STW collector needs no write barrier.
    ///
    /// # Safety
    /// `parent` must be owned by this heap. A non-null child must be live in
    /// this heap or a leased immutable literal. A null parent returns an error.
    pub(crate) unsafe fn set_ref(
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
    /// `parent` must refer to an original live object owned by this heap.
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
    pub(crate) unsafe fn root(&mut self, slot: GcSlot) -> Result<Root, GcError> {
        if slot.is_null() {
            return Err(GcError::InvalidSlot);
        }
        self.roots.insert(slot)
    }

    /// Checked host ingress: reject another heap's token before resolving its
    /// index/generation. Keep the lease or another root live across safepoints
    /// at which the resulting slot is still needed.
    pub(crate) fn root_slot(&self, root: &Root) -> Result<GcSlot, GcError> {
        self.roots.resolve(root)
    }

    pub(super) fn prepare_static_roots(&mut self, count: usize) -> Result<(), GcError> {
        assert!(count >= self.static_roots.len());
        self.static_roots
            .try_reserve(count - self.static_roots.len())
            .map_err(|_| GcError::AllocationFailure)?;
        self.static_roots.resize(count, GcSlot::NULL);
        Ok(())
    }

    pub(super) fn static_root(&self, slot: u32) -> GcSlot {
        self.static_roots[slot as usize]
    }

    /// # Safety
    /// The reference must be live in this heap or a literal leased by its lineage.
    pub(super) unsafe fn set_static_root(&mut self, slot: u32, value: GcSlot) {
        self.static_roots[slot as usize] = value;
    }

    pub(crate) fn with_scope<R>(&mut self, run: impl FnOnce(&mut HandleScope<'_>) -> R) -> R {
        let base = self.scoped.len();
        run(&mut HandleScope { heap: self, base })
    }

    pub(crate) fn set_min_gc_threshold(&mut self, threshold: usize) {
        self.min_threshold = threshold;
        self.update_threshold();
    }

    #[cfg(test)]
    pub(super) fn collect_after_next_allocation(&mut self) {
        self.next_threshold = self.live_bytes.saturating_add(1);
    }

    pub(crate) fn collection_due(&self) -> bool {
        self.live_bytes >= self.next_threshold
    }

    /// # Safety
    /// Each non-null VM root must point to its original live object in this heap
    /// or a leased immutable literal. The slice must cover all VM refs needed after
    /// this safepoint unless they are reachable through another root. Inactive
    /// or uninitialized bank entries must not be part of the slice. Call
    /// `collect_with_weak` instead if raw weak keys will be used after this GC.
    pub(crate) unsafe fn collect(&mut self, vm_roots: &[GcSlot]) -> Result<(), GcError> {
        // SAFETY: same safepoint contract as collect_with_weak.
        unsafe { self.collect_with_weak(vm_roots, |_| {}) }
    }

    /// Trace roots, then process weak entries while even unmarked objects are
    /// still live. Only after the callback returns may storage be recycled.
    ///
    /// # Safety
    /// `vm_roots` must satisfy `collect`'s safepoint contract. Weak tables using
    /// raw slots must retain only marked keys on success; such keys must have
    /// been live when registered, with every intervening sweep pruning them.
    pub(crate) unsafe fn collect_with_weak(
        &mut self,
        vm_roots: &[GcSlot],
        prune: impl FnOnce(&Marked<'_>),
    ) -> Result<(), GcError> {
        self.roots.drain_releases();
        let mut cycle = MarkCycle {
            heap: self,
            finished: false,
        };
        // SAFETY: VM roots are validated by the caller and other root sources
        // are established by their registration contracts.
        unsafe { cycle.mark(vm_roots)? };
        prune(&Marked { heap: cycle.heap });
        // SAFETY: marking completed and no allocations have been reclaimed.
        // Keep this after the external callback so a panic there cannot delete
        // diagnostic records on a cycle which never sweeps.
        unsafe {
            cycle.heap.callables.prune_marked();
            cycle.heap.error_origins.prune_marked();
        }
        cycle.heap.sweep();
        cycle.finished = true;
        Ok(())
    }

    fn sweep(&mut self) {
        let small_bytes = self
            .pool
            .as_ref()
            .map_or(0, |pool| self.classes.sweep(pool));
        let mut individual_bytes = 0;
        self.individual.retain(|block| {
            // SAFETY: this entry owns an initialized individual object.
            let keep = unsafe { block.object_ptr().sweep_individual() };
            if keep {
                individual_bytes += block.size();
            }
            keep
        });
        // Both sums cover a subset of the bytes checked during allocation.
        self.live_bytes = small_bytes + individual_bytes;
        self.update_threshold();
    }

    fn update_threshold(&mut self) {
        self.next_threshold = self.live_bytes.saturating_mul(2).max(self.min_threshold);
    }
}

/// View of liveness at the weak-processing boundary, before reclamation.
pub(crate) struct Marked<'a> {
    heap: &'a GcHeap,
}

impl Marked<'_> {
    /// # Safety
    /// A non-null `slot` must designate its original object in this heap, still
    /// allocated at this callback (it need not be marked). Null returns false.
    pub(crate) unsafe fn is_marked(&self, slot: GcSlot) -> bool {
        // SAFETY: the caller establishes ownership and the object hasn't been swept.
        slot.0.is_some_and(|ptr| unsafe { ptr.is_marked() })
    }

    /// # Safety
    /// A non-null `slot` must satisfy `is_marked`'s ownership and lifetime rule.
    /// Null returns an error.
    pub(crate) unsafe fn layout_tag(&self, slot: GcSlot) -> Result<u16, GcError> {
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
            // SAFETY: all gray objects live through tracing. Marking mutates
            // disjoint headers/bitmaps, never these typed tail bytes.
            for &slot in unsafe { ptr.refs() } {
                // SAFETY: allocation and stores admit only live same-heap
                // edges, and sweeping never reclaims a reachable target.
                unsafe { Self::visit(&mut gray, slot)? };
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
pub(crate) struct HandleScope<'a> {
    heap: &'a mut GcHeap,
    base: usize,
}

impl HandleScope<'_> {
    /// # Safety
    /// Each non-null `slot` must refer to its original live object in this heap.
    pub(crate) unsafe fn keep(&mut self, slot: GcSlot) -> Result<(), GcError> {
        if !slot.is_null() {
            self.reserve()?;
            self.heap.scoped.push(slot);
        }
        Ok(())
    }

    /// Allocate and automatically root the result in this scope.
    ///
    /// # Safety
    /// Every non-null `refs` entry must refer to its original live object in
    /// this heap, as for `GcHeap::alloc`.
    pub(crate) unsafe fn alloc(
        &mut self,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Result<GcSlot, GcError> {
        self.reserve()?;
        // SAFETY: the caller establishes the provenance of refs.
        let slot = unsafe { self.heap.alloc(tag, refs, scalars)? };
        self.heap.scoped.push(slot);
        Ok(slot)
    }

    pub(crate) fn with_scope<R>(&mut self, run: impl FnOnce(&mut HandleScope<'_>) -> R) -> R {
        self.heap.with_scope(run)
    }

    /// # Safety
    /// `vm_roots` must satisfy the same contract as `GcHeap::collect`.
    pub(crate) unsafe fn collect(&mut self, vm_roots: &[GcSlot]) -> Result<(), GcError> {
        // SAFETY: the scope's roots supplement, but do not validate, vm_roots.
        unsafe { self.heap.collect(vm_roots) }
    }

    fn reserve(&mut self) -> Result<(), GcError> {
        self.heap
            .scoped
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)
    }
}

impl Drop for HandleScope<'_> {
    fn drop(&mut self) {
        self.heap.scoped.truncate(self.base);
    }
}
