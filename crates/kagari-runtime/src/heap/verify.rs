//! Independent stopped-heap oracle for tests and scheduled GC stress.
//! Follow physical edges before reclamation. Never ask the marker, remembered
//! set or allocation ages which objects to visit.

use kagari_exec::heap::{BARRIER, REMEMBERED};
use std::collections::{HashMap, HashSet};

use super::{GcError, GcHeap, GcSlot, collection::Collection, page::SLOT_SIZES, storage::GcPtr};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Owner {
    Closure(usize, u32),
    Script {
        lease: usize,
        body: u32,
        queued: bool,
    },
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
pub(super) type Occupied = HashMap<usize, bool>;

struct Object {
    ptr: GcPtr,
    tag: u16,
    edges: Vec<GcSlot>,
    shared: Option<(usize, u32)>,
}

pub(super) struct Graph {
    kind: Collection,
    occupied: Occupied,
    log: Vec<(GcPtr, u8, Vec<u8>)>,
    full_required: bool,
    objects: Vec<Object>,
    literals: HashSet<GcPtr>,
    handles: Vec<(usize, usize, GcSlot)>,
    owners: Owners,
}

impl GcHeap {
    fn occupancy(&self) -> Occupied {
        self.roots.check_handles();
        self.literals.check_unmarked();
        let mut occupied = Occupied::new();
        let (mut bytes, mut old_bytes) = self
            .classes
            .check_occupancy(&mut occupied, self.reserved_string.map(|r| r.0));
        if let Some((ptr, class)) = self.reserved_string {
            assert_eq!(occupied.remove(&ptr.addr()), Some(false));
            bytes -= SLOT_SIZES[class];
        }
        assert!(self.old_individual <= self.individual.len());
        for (i, block) in self.individual.iter().enumerate() {
            let ptr = block.object_ptr();
            // SAFETY: this vector owns initialized individual storage.
            let old = unsafe { ptr.is_old() };
            assert_eq!(old, i < self.old_individual);
            assert!(!unsafe { ptr.is_marked() });
            assert!(occupied.insert(ptr.addr(), old).is_none());
            bytes += block.size();
            if old {
                old_bytes += block.size();
            }
        }
        assert_eq!(old_bytes, self.baseline, "GC stress: allocation baseline");
        assert_eq!(bytes, self.live_bytes, "GC stress: occupied bytes");
        occupied
    }

    fn owners(&self, occupied: &Occupied) -> Owners {
        let mut owners = Owners::new();
        self.callables.check_owners(&mut owners, occupied);
        self.futures.check_owners(&mut owners, occupied);
        self.structure_origins.check_owners(&mut owners, occupied);
        assert!(self.old_finalizers <= self.finalizers.len());
        for (i, &ptr) in self.finalizers.iter().enumerate() {
            assert_eq!(occupied.get(&ptr.addr()), Some(&(i < self.old_finalizers)));
            assert!(
                owners
                    .insert(GcSlot::from_ptr(ptr), Owner::Finalizer)
                    .is_none()
            );
        }
        for slot in owners.keys() {
            assert!(
                occupied.contains_key(&slot.ptr().unwrap().addr()),
                "dangling weak key"
            );
        }
        owners
    }

    /// # Safety
    /// Publish allocation words and root releases first. All input slots
    /// must have the same provenance and validity as for a full trace.
    pub(super) unsafe fn snapshot(
        &self,
        vm: &[GcSlot],
        kind: Collection,
    ) -> Result<Option<Graph>, GcError> {
        #[cfg(all(feature = "gc-stress", not(test)))]
        if self.stress.is_none() {
            return Ok(None);
        }
        let occupied = self.occupancy();
        let owners = self.owners(&occupied);
        let handles: Vec<_> = self.roots.live_handles().collect();
        let mut pending: Vec<_> = vm
            .iter()
            .chain(&self.static_roots)
            .chain(&self.scoped)
            .copied()
            .chain(handles.iter().map(|entry| entry.2))
            .filter_map(GcSlot::ptr)
            .collect();
        let mut objects = Vec::new();
        let mut literals = HashSet::new();
        let mut seen = HashSet::new();
        while let Some(ptr) = pending.pop() {
            if !seen.insert(ptr) {
                continue;
            }
            if !occupied.contains_key(&ptr.addr()) {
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
        let queued: HashSet<_> = self.dirty.parents.iter().copied().collect();
        assert_eq!(
            queued.len(),
            self.dirty.parents.len(),
            "duplicate dirty parent"
        );
        let mut log = Vec::new();
        for &ptr in &self.dirty.parents {
            assert!(occupied.contains_key(&ptr.addr()));
            // SAFETY: this is an initialized managed slot in the stopped heap.
            unsafe {
                assert_ne!(ptr.flags() & REMEMBERED, 0);
                assert_eq!(ptr.flags() & BARRIER != 0, ptr.card_bytes().is_some());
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
                let logged = queued.contains(&ptr);
                assert_eq!(ptr.flags() & REMEMBERED != 0, logged);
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
            occupied,
            log,
            full_required: self.dirty.full_required,
            objects,
            literals,
            handles,
            owners,
        }))
    }
}

impl Graph {
    pub(super) fn check_rollback(&self, heap: &GcHeap) {
        let occupied = heap.occupancy();
        assert_eq!(occupied, self.occupied);
        assert_eq!(heap.owners(&occupied), self.owners);
        assert!(heap.roots.live_handles().eq(self.handles.iter().copied()));
        assert_eq!(heap.dirty.full_required, self.full_required);
        assert_eq!(heap.dirty.parents.len(), self.log.len());
        for (ptr, (before, flags, cards)) in heap.dirty.parents.iter().zip(&self.log) {
            assert_eq!(ptr, before);
            // SAFETY: the complete allocation set and queue identity agree.
            unsafe {
                assert_eq!(ptr.flags(), *flags);
                assert_eq!(ptr.card_bytes().unwrap_or_default(), cards);
            }
        }
    }

    /// # Safety
    /// Use the same stopped heap. No intervening allocation may have
    /// reused a snapshot address, including a released or pooled page.
    pub(super) unsafe fn check(mut self, heap: &GcHeap) {
        let occupied = heap.occupancy();
        assert_eq!(heap.baseline, heap.live_bytes);
        assert!(occupied.values().all(|&old| old));
        if self.kind == Collection::Minor {
            for (addr, old) in self.occupied {
                assert!(
                    !old || occupied.contains_key(&addr),
                    "Minor reclaimed old storage"
                );
            }
        }
        assert!(!heap.dirty.full_required);
        assert!(heap.dirty.parents.is_empty());
        for (ptr, _, _) in self.log {
            if occupied.contains_key(&ptr.addr()) {
                // SAFETY: even a conservatively retained parent is still
                // allocated. The stop cannot reuse a dead object's address.
                unsafe {
                    assert_eq!(ptr.flags() & REMEMBERED, 0);
                    assert!(ptr.card_bytes().unwrap_or_default().iter().all(|&v| v == 0));
                }
            }
        }
        let owners = heap.owners(&occupied);
        assert!(
            heap.roots.live_handles().eq(self.handles),
            "changed root handle"
        );
        for ptr in self.literals {
            assert!(heap.literals.owns(ptr), "lost literal lease");
        }
        for object in &self.objects {
            assert!(
                occupied.contains_key(&object.ptr.addr()),
                "GC stress: lost reachable object"
            );
        }
        if self.kind == Collection::Full {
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
            .retain(|slot, _| occupied.contains_key(&slot.ptr().unwrap().addr()));
        assert_eq!(owners, self.owners, "lost or changed weak owner");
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
                assert!(ptr.is_old());
                assert_eq!(ptr.flags() & REMEMBERED, 0);
                if let Some(cards) = ptr.card_bytes() {
                    assert!(cards.iter().all(|&b| b == 0));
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
            graph.check(&heap);
        }
    }
}
