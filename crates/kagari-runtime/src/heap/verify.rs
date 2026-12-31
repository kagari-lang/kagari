//! Independent stopped-heap oracle for tests and scheduled GC stress.
//! Follow strong roots and physical edges independently of production
//! decisions. Also verify closure of the conservatively retained graph.

use kagari_exec::heap::{ArrayKind, BARRIER, IMMORTAL, LARGE, REMEMBERED};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use crate::code::Selection;

use super::{
    GcError, GcHeap, GcSlot,
    collection::{Collection, Stop},
    page::{DATA_OFFSET, PAGE_BYTES},
    roots::RootProvider,
    storage::{GC_MARKED, GcPtr},
};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Selected {
    unit: usize,
    local: u32,
    descriptors: usize,
}

impl From<&Selection> for Selected {
    fn from(selection: &Selection) -> Self {
        Self {
            unit: Arc::as_ptr(&selection.body.unit).addr(),
            local: selection.body.local().index(),
            descriptors: Arc::as_ptr(&selection.descriptors).addr(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Owner {
    Closure(Selected),
    Script { selection: Selected, queued: bool },
    Pending(usize),
    Pair(usize),
    Task(usize),
    Scope(usize, u64),
    Origin(u64),
    Finalizer,
}

pub(super) type Owners = HashMap<GcSlot, Owner>;
// All initialized addresses and their precommit ages. Age is an independent
// preservation obligation, never a condition for walking an edge.
pub(super) type Occupied = HashMap<GcPtr, bool>;

#[derive(Default)]
pub(super) struct Inventory {
    // Detached storage still contributes to both charges but must
    // never be traced, handed to a callback or used as a weak key.
    live: Occupied,
    frozen: HashMap<GcPtr, bool>,
}

impl Inventory {
    pub(super) fn check_page(&self, stride: usize, size: u16, count: u16, string_only: bool) {
        assert_eq!(usize::from(size), stride);
        if string_only {
            assert!(matches!(stride, 12 | 20 | 24 | 28));
        }
        let capacity = ((PAGE_BYTES - DATA_OFFSET) / stride).min(256);
        assert_eq!(usize::from(count), capacity);
        assert!(DATA_OFFSET + capacity * stride <= PAGE_BYTES);
    }

    /// # Safety
    /// The page owns this initialized slot throughout the stopped inspection.
    pub(super) unsafe fn check_slot(&self, ptr: GcPtr, stride: usize, string_only: bool) {
        assert!(ptr.addr().is_multiple_of(if string_only { 4 } else { 16 }));
        // SAFETY: the header is readable even for an unswept dead slot.
        assert_eq!(unsafe { ptr.flags() } & (LARGE | IMMORTAL), 0);
        unsafe { Self::check_cards(ptr, stride) };
        if string_only {
            let len = unsafe { ptr.string_len() }.expect("non-string on a string page");
            assert_eq!((8 + len as usize).next_multiple_of(4), stride);
        }
    }

    // The caller supplies the actual allocation extent. Reconstruct both
    // bounds before allowing the production scanner to lend a card slice.
    unsafe fn check_cards(ptr: GcPtr, extent: usize) {
        // SAFETY: only inspect the initialized header, never a detached payload.
        let expected = if unsafe { ptr.tag() } == ArrayKind::Ref as u16
            && let Ok(array) = unsafe { GcSlot::from_ptr(ptr).array() }
        {
            let base = array
                .len
                .checked_mul(size_of::<GcSlot>())
                .unwrap()
                .checked_add(8)
                .unwrap();
            assert!(base <= extent, "reference slots exceed physical allocation");
            let carded = array.len >= 64;
            let bytes = if carded { array.len.div_ceil(64) } else { 0 };
            if unsafe { ptr.flags() } & LARGE != 0 {
                let used = base.checked_add(bytes).unwrap();
                assert_eq!(
                    used.next_multiple_of(align_of::<GcSlot>()),
                    extent,
                    "reference length disagrees with block extent"
                );
            }
            if carded {
                assert!(
                    bytes <= extent - base,
                    "card tail exceeds physical allocation"
                );
                Some((ptr.addr() + base, bytes))
            } else {
                None
            }
        } else {
            None
        };
        let actual = unsafe { ptr.card_tail() }.map(|(base, n)| (base.addr(), n));
        assert_eq!(actual, expected, "card tail disagrees with physical length");
    }

    pub(super) fn record(&mut self, ptr: GcPtr, old: bool, frozen: Option<bool>) {
        if let Some(survives) = frozen {
            assert!(old);
            assert!(self.frozen.insert(ptr, survives).is_none());
            if !survives {
                return;
            }
        }
        assert!(self.live.insert(ptr, old).is_none());
    }
}

struct Object {
    ptr: GcPtr,
    tag: u16,
    edges: Vec<GcSlot>,
    shared: Option<Selected>,
}

pub(super) struct Graph {
    kind: Collection,
    exact: bool,
    occupied: Occupied,
    frozen: HashMap<GcPtr, bool>,
    log: Vec<(GcPtr, u8, Vec<u8>)>,
    full_required: bool,
    objects: Vec<Object>,
    literals: HashSet<GcPtr>,
    handles: Vec<(usize, usize, GcSlot)>,
    recent: Range<usize>,
    owners: Owners,
}

impl GcHeap {
    fn occupancy(&self) -> Inventory {
        self.roots.check_handles();
        let marking = self.phase.marking();
        if !marking {
            self.literals.check_unmarked();
        }
        let mut inventory = Inventory::default();
        let (mut bytes, mut old_bytes) = self.classes.check_occupancy(&mut inventory, marking);
        #[cfg(feature = "jit-dump")]
        let page_bytes = bytes;
        let frozen = self.phase.frozen_blocks();
        assert_eq!(
            self.phase.sweeping(),
            self.classes.has_unswept() || frozen > 0
        );
        assert!(frozen <= self.old_individual);
        assert!(self.old_individual <= self.individual.len());
        for (i, block) in self.individual.iter().enumerate() {
            let ptr = block.object_ptr();
            // SAFETY: this vector owns initialized individual storage.
            assert_eq!(unsafe { ptr.flags() } & (LARGE | IMMORTAL), LARGE);
            unsafe { Inventory::check_cards(ptr, block.size()) };
            let old = unsafe { ptr.is_old() };
            assert_eq!(old, i < self.old_individual);
            let marked = unsafe { ptr.is_marked() };
            assert!(!marked || (marking && old) || i < frozen);
            inventory.record(ptr, old, (i < frozen).then_some(marked));
            bytes += block.size();
            if old {
                old_bytes += block.size();
            }
        }
        #[cfg(feature = "jit-dump")]
        assert_eq!(bytes - page_bytes, self.block_bytes);
        assert_eq!(old_bytes, self.baseline, "GC stress: allocation baseline");
        assert_eq!(bytes, self.live_bytes, "GC stress: occupied bytes");
        assert!(self.major_retained <= self.baseline);
        for (&ptr, &survives) in &inventory.frozen {
            if !survives {
                // SAFETY: the frozen owner still pins its header. A dead
                // object cannot receive a write after the closing Minor.
                assert_eq!(unsafe { ptr.flags() } & REMEMBERED, 0);
            }
        }
        inventory
    }

    fn check_remembered(&self, occupied: &Occupied) {
        let queued: HashSet<_> = self.dirty.parents.iter().copied().collect();
        assert_eq!(
            queued.len(),
            self.dirty.parents.len(),
            "duplicate dirty parent"
        );
        for ptr in &queued {
            assert_eq!(occupied.get(ptr), Some(&true), "invalid dirty parent");
        }
        // Include every old object, even when a fresh Full will discard it
        // without walking its edges. Never visit an unreachable Native tail.
        for (&ptr, &old) in occupied {
            let logged = queued.contains(&ptr);
            // SAFETY: occupancy checked this slot and the physical card extent.
            let flags = unsafe { ptr.flags() };
            assert_eq!(
                flags & REMEMBERED != 0,
                logged,
                "remembered bit/log mismatch"
            );
            let cards = unsafe { ptr.card_bytes() };
            assert_eq!(flags & BARRIER != 0, old && (!logged || cards.is_some()));
            if let Some(cards) = cards {
                let may_be_dirty = logged || (old && self.dirty.full_required);
                assert!(
                    cards.iter().all(|&v| v <= u8::from(may_be_dirty)),
                    "invalid card state"
                );
            }
        }
    }

    fn owners(&self, occupied: &Occupied) -> Owners {
        let mut owners = Owners::new();
        self.callables
            .check_owners(&mut owners, occupied, self.phase.marking());
        self.futures.check_owners(&mut owners, occupied);
        self.structure_origins.check_owners(&mut owners, occupied);
        assert!(self.old_finalizers <= self.finalizers.len());
        for (i, &ptr) in self.finalizers.iter().enumerate() {
            assert_eq!(occupied.get(&ptr), Some(&(i < self.old_finalizers)));
            assert!(
                owners
                    .insert(GcSlot::from_ptr(ptr), Owner::Finalizer)
                    .is_none()
            );
        }
        for slot in owners.keys() {
            assert!(
                occupied.contains_key(&slot.ptr().unwrap()),
                "dangling weak key"
            );
        }
        owners
    }

    /// # Safety
    /// Publish allocation words first. Drain root releases before a new
    /// trace. Pure sweep leaves the root table untouched. All input slots
    /// must have the same provenance and validity as for a full trace.
    pub(super) unsafe fn snapshot(
        &self,
        roots: &dyn RootProvider,
        kind: Collection,
    ) -> Result<Option<Graph>, GcError> {
        #[cfg(all(feature = "gc-stress", not(test)))]
        if self.stress.is_none() {
            return Ok(None);
        }
        let Inventory {
            live: occupied,
            frozen,
        } = self.occupancy();
        let owners = self.owners(&occupied);
        let handles: Vec<_> = self.roots.live_handles().collect();
        let recent = self.roots.recent();
        // Use every handle in the independent walk, even when a second
        // alias would hide a missed registration from the liveness check.
        for &(index, _, slot) in &handles {
            if let Some(ptr) = slot.ptr()
                && occupied.get(&ptr) == Some(&false)
            {
                assert!(recent.contains(&index), "unrecorded young root");
            }
        }
        let mut pending = Vec::new();
        roots.visit(&mut |run| {
            pending.extend(run.iter().copied().filter_map(GcSlot::ptr));
            Ok(())
        })?;
        pending.extend(
            self.static_roots
                .iter()
                .chain(&self.scoped)
                .copied()
                .chain(handles.iter().map(|entry| entry.2))
                .filter_map(GcSlot::ptr),
        );
        let mut objects = Vec::new();
        let mut literals = HashSet::new();
        let mut seen = HashSet::new();
        // Always exhaust current roots first. A Minor also preserves all
        // old owners. A saved cursor can still read a tail after its last
        // root disappears. At Major commit every floating survivor must
        // retain its outgoing edges, literals and code selection too.
        let mut retained = occupied.iter().filter_map(|(&ptr, &old)| {
            let keep = match kind {
                Collection::Minor => old,
                // SAFETY: only inspect initialized, still attached owners.
                Collection::Full => self.phase.marking() && unsafe { ptr.is_marked() },
            };
            keep.then_some(ptr)
        });
        while let Some(ptr) = pending.pop().or_else(|| retained.next()) {
            if !seen.insert(ptr) {
                continue;
            }
            if !occupied.contains_key(&ptr) {
                assert!(
                    self.literals.owns(ptr),
                    "GC stress: missing object or literal"
                );
                literals.insert(ptr);
                continue;
            }
            // SAFETY: this initialized slot was just located in this heap.
            let (tag, edges, shared) =
                unsafe { (ptr.tag(), ptr.physical_edges()?, ptr.shared_tag()) };
            pending.extend(edges.iter().copied().filter_map(GcSlot::ptr));
            objects.push(Object {
                ptr,
                tag,
                edges,
                shared: self.callables.check_shared(shared),
            });
        }
        // Derive reachability first. A broken barrier must not change the oracle.
        self.check_remembered(&occupied);
        let mut log = Vec::new();
        for &ptr in &self.dirty.parents {
            // SAFETY: this is an initialized managed slot in the stopped heap.
            unsafe {
                log.push((
                    ptr,
                    ptr.flags(),
                    ptr.card_bytes().unwrap_or_default().to_vec(),
                ));
            }
        }
        for object in &objects {
            // SAFETY: the walk checked this object and every target by address.
            unsafe {
                let ptr = object.ptr;
                let logged = ptr.flags() & REMEMBERED != 0;
                if self.dirty.full_required || !ptr.is_old() {
                    continue;
                }
                let cards = ptr.card_bytes();
                for (index, edge) in object.edges.iter().enumerate() {
                    if let Some(child) = edge.ptr()
                        && !literals.contains(&child)
                        && !child.is_old()
                    {
                        assert!(logged, "missing old-to-young record");
                        if let Some(cards) = cards {
                            assert_eq!(cards[index / 64], 1, "missing dirty card");
                        }
                    }
                }
            }
        }
        Ok(Some(Graph {
            kind,
            exact: kind == Collection::Full && !self.phase.marking(),
            occupied,
            frozen,
            log,
            full_required: self.dirty.full_required,
            objects,
            literals,
            handles,
            recent,
            owners,
        }))
    }
}

impl Graph {
    /// # Safety
    /// All snapshot owners are still attached and no storage has been reused.
    pub(super) unsafe fn check_decision(&self) {
        for object in &self.objects {
            if self.kind == Collection::Full || !self.occupied[&object.ptr] {
                // SAFETY: read the selected marks while even dead Native
                // payloads are still initialized. Check reclamation separately.
                assert!(
                    unsafe { object.ptr.is_marked() },
                    "unmarked reachable object"
                );
            }
        }
    }

    fn check_unchanged(&self, heap: &GcHeap) -> Inventory {
        let inventory = heap.occupancy();
        heap.check_remembered(&inventory.live);
        assert_eq!(inventory.live, self.occupied);
        assert_eq!(heap.owners(&inventory.live), self.owners);
        assert!(heap.roots.live_handles().eq(self.handles.iter().copied()));
        assert_eq!(heap.roots.recent(), self.recent);
        assert_eq!(heap.dirty.full_required, self.full_required);
        assert_eq!(heap.dirty.parents.len(), self.log.len());
        for (ptr, (before, flags, cards)) in heap.dirty.parents.iter().zip(&self.log) {
            assert_eq!(ptr, before);
            // SAFETY: the complete allocation set and queue identity agree.
            // Frozen marks are checked by owner below.
            unsafe {
                assert_eq!(ptr.flags() & !GC_MARKED, *flags & !GC_MARKED);
                assert_eq!(ptr.card_bytes().unwrap_or_default(), cards);
            }
        }
        inventory
    }

    pub(super) fn check_rollback(&self, heap: &GcHeap) {
        assert_eq!(self.check_unchanged(heap).frozen, self.frozen);
    }

    /// # Safety
    /// No allocation or mutator access since the snapshot.
    pub(super) unsafe fn check_sweep(self, heap: &GcHeap, stop: Stop) {
        let inventory = self.check_unchanged(heap);
        if let Stop::RecoverSweep(request) = stop
            && heap.phase.sweeping()
        {
            assert!(
                request <= heap.max_live_bytes - heap.live_bytes,
                "recovery stopped short of physical fit"
            );
        }
        if matches!(stop, Stop::DrainSweep) {
            assert!(!heap.phase.sweeping(), "DrainSweep retained a sweep phase");
            assert!(inventory.frozen.is_empty());
        }
        for (ptr, survives) in inventory.frozen {
            assert_eq!(self.frozen.get(&ptr), Some(&survives));
        }
        // SAFETY: no live address or owner changed during the slice.
        unsafe { self.check_edges(heap, false) };
    }

    /// # Safety
    /// Use the same stopped heap. No intervening allocation may have
    /// reused a snapshot address, including a released or pooled page.
    pub(super) unsafe fn check(mut self, heap: &GcHeap, stop: Stop) {
        let Inventory {
            live: occupied,
            frozen,
        } = heap.occupancy();
        assert_eq!(heap.baseline, heap.live_bytes);
        assert!(occupied.values().all(|&old| old));
        if heap.quarantined || matches!(stop, Stop::Trace(Collection::Full)) {
            assert!(frozen.is_empty(), "full trace retained frozen owners");
            assert!(!heap.phase.marking() && !heap.phase.sweeping());
        } else if self.kind == Collection::Minor {
            assert_eq!(frozen, self.frozen);
        }
        assert!(!heap.dirty.full_required);
        assert!(heap.roots.recent().is_empty());
        assert!(heap.dirty.parents.is_empty());
        heap.check_remembered(&occupied);
        let owners = heap.owners(&occupied);
        assert!(
            heap.roots.live_handles().eq(self.handles.iter().copied()),
            "changed root handle"
        );
        for object in &self.objects {
            assert!(
                occupied.contains_key(&object.ptr),
                "GC stress: lost reachable object"
            );
        }
        if self.exact {
            assert_eq!(
                occupied.len(),
                self.objects.len(),
                "full collection left garbage"
            );
            let tags: HashSet<_> = self
                .objects
                .iter()
                .filter(|o| o.shared.is_some())
                .map(|o| o.tag)
                .collect();
            assert_eq!(
                heap.callables.shared_count(),
                tags.len(),
                "unused code binding"
            );
        }
        // Conservative survivors must retain their metadata too. Compare
        // by address before reading any payload, including dangling keys.
        self.owners
            .retain(|slot, _| occupied.contains_key(&slot.ptr().unwrap()));
        assert_eq!(owners, self.owners, "lost or changed weak owner");
        // SAFETY: every reachable address is still valid.
        unsafe { self.check_edges(heap, true) };
    }

    unsafe fn check_edges(self, heap: &GcHeap, committed: bool) {
        for ptr in self.literals {
            assert!(heap.literals.owns(ptr), "lost literal lease");
        }
        for Object {
            ptr,
            tag,
            edges,
            shared,
        } in self.objects
        {
            // SAFETY: all reachable objects and edges were checked by address
            // before rereading any payload. Only live Native payloads may trace.
            unsafe {
                if committed {
                    assert!(ptr.is_old());
                    assert_eq!(ptr.flags() & REMEMBERED, 0);
                    if let Some(cards) = ptr.card_bytes() {
                        assert!(cards.iter().all(|&b| b == 0));
                    }
                }
                assert_eq!(ptr.tag(), tag);
                assert_eq!(ptr.physical_edges().unwrap(), edges);
                assert_eq!(heap.callables.check_shared(ptr.shared_tag()), shared);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_exec::heap::AUX;

    #[test]
    #[should_panic(expected = "reference length disagrees with block extent")]
    fn rejects_a_short_header_even_when_a_vacant_slot_looks_like_clean_cards() {
        let mut heap = GcHeap::new();
        let array = heap
            .alloc_array(ArrayKind::Ref, 129, |h, n| h.check_allocation(n))
            .unwrap();
        // SAFETY: shorten the count only. All 129 entries are vacant and
        // the original allocation remains pinned throughout the inspection.
        unsafe {
            array
                .ptr()
                .unwrap()
                .uninitialized()
                .add(AUX)
                .cast::<u32>()
                .write(128);
        }
        heap.occupancy();
    }

    #[test]
    #[should_panic(expected = "remembered bit/log mismatch")]
    fn detects_an_unlogged_unreachable_old_owner_before_full() {
        let mut heap = GcHeap::new();
        // SAFETY: discard only the dirty index. Even with no surviving
        // root the old header is readable up to the next liveness commit.
        unsafe {
            let parent = heap.alloc_edge(0, GcSlot::NULL).unwrap();
            heap.minor(&[parent]).unwrap();
            heap.set_ref(parent, 0, parent).unwrap();
            heap.dirty.parents.pop().unwrap();
            heap.snapshot(&[], Collection::Full).unwrap();
        }
    }

    #[test]
    #[should_panic(expected = "missing dirty card")]
    fn detects_a_lost_last_partial_card_even_with_a_logged_parent() {
        let mut heap = GcHeap::new();
        // SAFETY: transfer the dirty bit to an in-bounds but unrelated
        // card. The young leaf is the only edge, at physical index 128.
        unsafe {
            let parent = heap
                .alloc_array(ArrayKind::Ref, 129, |h, n| h.check_allocation(n))
                .unwrap();
            heap.minor(&[parent]).unwrap();
            let child = heap.alloc_leaf(0, &[41]).unwrap();
            heap.array_set_ref(parent, 128, child).unwrap();
            let ptr = parent.ptr().unwrap();
            assert_eq!(ptr.card_bytes().unwrap(), [0, 0, 1]);
            ptr.clear_cards();
            ptr.dirty_cards(0, 1);
            heap.classes.commit_allocations();
            heap.snapshot(&[parent], Collection::Minor).unwrap();
        }
    }

    #[test]
    #[should_panic(expected = "DrainSweep retained a sweep phase")]
    fn detects_incomplete_drain_with_identical_live_edges() {
        let mut heap = GcHeap::new();
        let roots = [heap.alloc_leaf(0, &[1]).unwrap()];
        // SAFETY: keep the live leaf frozen and simulate a drain that
        // returned success without processing its last page.
        unsafe {
            heap.minor(&roots).unwrap();
            heap.start_mark(&roots, 1).unwrap();
            let graph = heap.snapshot(&roots, Collection::Minor).unwrap().unwrap();
            graph.check_sweep(&heap, Stop::DrainSweep);
        }
    }

    #[test]
    #[should_panic(expected = "recovery stopped short of physical fit")]
    fn detects_a_false_early_fit_with_the_same_live_graph() {
        let mut heap = GcHeap::with_limit(16);
        let roots = [heap.alloc_leaf(0, &[1]).unwrap()];
        // SAFETY: the only page is still frozen. No mutation intervenes
        // before simulating a premature recovery return one byte short.
        unsafe {
            heap.minor(&roots).unwrap();
            heap.start_mark(&roots, 1).unwrap();
            let graph = heap.snapshot(&roots, Collection::Minor).unwrap().unwrap();
            graph.check_sweep(&heap, Stop::RecoverSweep(1));
        }
    }

    #[test]
    #[should_panic(expected = "full trace retained frozen owners")]
    fn detects_freeze_in_place_of_synchronous_full_reclamation() {
        let mut heap = GcHeap::new();
        let roots = [heap.alloc_leaf(0, &[1]).unwrap()];
        // SAFETY: the same rooted leaf survives. Present an incremental
        // Finish as a synchronous Full with the correct surviving graph.
        unsafe {
            heap.minor(&roots).unwrap();
            let graph = heap.snapshot(&roots, Collection::Full).unwrap().unwrap();
            heap.start_mark(&roots, 1).unwrap();
            graph.check(&heap, Stop::Trace(Collection::Full));
        }
    }

    #[test]
    #[should_panic(expected = "missing old-to-young record")]
    fn detects_lost_write_in_an_unrooted_continuation() {
        let mut heap = GcHeap::new();
        // SAFETY: only simulate the lost recording. No reclamation
        // occurs after the invalid state is introduced.
        unsafe {
            let owner = heap.alloc(0, &[GcSlot::NULL; 2], &[]).unwrap();
            heap.minor(&[owner]).unwrap();
            heap.start_mark(&[owner], 1).unwrap();
            let child = heap.alloc_leaf(0, &[37]).unwrap();
            heap.set_ref(owner, 1, child).unwrap();
            heap.dirty.parents.pop().unwrap().forget();
            heap.classes.commit_allocations();
            // No script root remains. The old cursor can still read slot 1.
            heap.snapshot(&[], Collection::Minor).unwrap();
        }
    }

    #[test]
    #[should_panic(expected = "GC stress: lost reachable object")]
    fn detects_lost_transitive_edge_before_rereading_it() {
        let mut heap = GcHeap::new();
        let child = heap.alloc_leaf(0, &[1]).unwrap();
        // SAFETY: child and parent are both live at snapshot time. Remove the
        // edge and collect without retaining a dereferenceable child borrow.
        unsafe {
            let parent = heap.alloc_edge(1, child).unwrap();
            heap.classes.commit_allocations();
            let graph = heap.snapshot(&[parent], Collection::Full).unwrap().unwrap();
            heap.set_ref(parent, 0, GcSlot::NULL).unwrap();
            heap.collect(&[parent]).unwrap();
            graph.check(&heap, Stop::Trace(Collection::Full));
        }
    }
}
