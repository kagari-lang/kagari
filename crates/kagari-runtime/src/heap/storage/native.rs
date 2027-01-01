//! Inline Rust payloads and their non-reentrant teardown.

use std::{
    alloc::Layout,
    any::TypeId,
    mem::needs_drop,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr::{self, NonNull},
    slice,
};

use crate::{
    heap::{GcError, GcHeap, GcSlot, HandleScope, collection::Collection, roots::Root},
    native::payload::NativeData,
    task::discard_panic,
};

use super::{EdgeVisitor, GC_IMMORTAL, GC_LARGE, GcPtr, ObjHeader, ObjKind};

/// A managed field owned by one installed payload. Safe construction creates
/// only an empty field; a populated field neither exposes nor leases its slot.
pub(crate) struct NativeEdge(GcSlot);

impl NativeEdge {
    pub(crate) const EMPTY: Self = Self(GcSlot::NULL);
}

pub(crate) type NativeEdgeVisitor<'a> = dyn FnMut(&NativeEdge) -> Result<(), GcError> + 'a;
type ErasedTrace = unsafe fn(GcPtr, &mut EdgeVisitor<'_>) -> Result<(), GcError>;

/// The provider's trace and indexed field projection for a traced payload.
pub(crate) struct NativeEdges<T> {
    pub(crate) trace: fn(&T, &mut NativeEdgeVisitor<'_>) -> Result<(), GcError>,
    pub(crate) field: fn(&mut T, usize) -> Option<&mut NativeEdge>,
}

/// Heap-private provider contract; this is not the Native binding API.
///
/// # Safety
/// All managed edges must be owned `NativeEdge` fields of the payload. `None`
/// promises no managed edges, even through interior mutability. `trace` must
/// visit every field in a bounded walk and propagate visitor errors. `field`
/// may only project a field covered by `trace` or return `None`. Neither may
/// modify, move, or publish edges, including on unwind. No alias outside the
/// heap may independently mutate or extract installed edges. Tracing, field
/// projection, and `Drop` must not reenter the owning heap; `Drop` cannot
/// resolve edges because their targets may already be retired.
pub(crate) unsafe trait NativePayload: Sized + Send + 'static {
    const EDGES: Option<NativeEdges<Self>>;
}

// SAFETY: NativeData forbids managed edges recursively and Copy excludes Drop.
unsafe impl<T: NativeData> NativePayload for T {
    const EDGES: Option<NativeEdges<Self>> = None;
}

struct NativeVTable {
    rust_type: TypeId,
    trace: Option<ErasedTrace>,
    drop: Option<unsafe fn(GcPtr)>,
}

#[repr(C)]
struct NativePrefix {
    header: ObjHeader,
    vtable: &'static NativeVTable,
}

#[repr(C)]
struct NativeObject<T> {
    prefix: NativePrefix,
    payload: T,
}

impl<T: NativePayload> NativeObject<T> {
    const VTABLE: NativeVTable = NativeVTable {
        rust_type: TypeId::of::<T>(),
        trace: if T::EDGES.is_some() {
            Some(Self::trace)
        } else {
            None
        },
        drop: if needs_drop::<T>() {
            Some(Self::destroy)
        } else {
            None
        },
    };

    unsafe fn trace(ptr: GcPtr, visit: &mut EdgeVisitor<'_>) -> Result<(), GcError> {
        let object = ptr.0.cast::<Self>().as_ptr();
        // SAFETY: the installed table identifies this exact live T. Borrow only
        // its payload, so the visitor can mark even a back edge to this header.
        let payload = unsafe { &(*object).payload };
        let edges = T::EDGES.expect("installed Native trace hook");
        (edges.trace)(payload, &mut |edge| visit(slice::from_ref(&edge.0)))
    }

    unsafe fn destroy(ptr: GcPtr) {
        let object = ptr.0.cast::<Self>().as_ptr();
        // SAFETY: this hook owns the sole teardown of the initialized T in
        // this retired slot. The prefix remains readable and the slot pinned.
        unsafe { ptr::drop_in_place(&raw mut (*object).payload) };
    }
}

impl GcPtr {
    pub(super) unsafe fn visit_native_edges(
        self,
        visit: &mut EdgeVisitor<'_>,
    ) -> Result<(), GcError> {
        // SAFETY: caller verified the live Native kind, whose initializer paired
        // the payload with its exact static vtable. Copy the hook before calling.
        if let Some(trace) = unsafe { self.native_vtable() }.trace {
            unsafe { trace(self, visit) }?;
        }
        Ok(())
    }

    unsafe fn native_vtable(self) -> &'static NativeVTable {
        // SAFETY: caller established that the slot contains a Native prefix,
        // which stays initialized even after the payload is detached/dropped.
        unsafe { (*self.0.cast::<NativePrefix>().as_ptr()).vtable }
    }

    unsafe fn retire_native(self) {
        // SAFETY: the unique finalizer registry entry names an initialized
        // Native object, and sweep owns exclusive access to its header.
        unsafe {
            let header = self.0.as_ptr();
            debug_assert!(matches!((*header).kind, ObjKind::Native));
            (*header).kind = ObjKind::RetiredNative;
            (*header).aux = 0;
        }
    }

    unsafe fn finalize_retired_native(self) -> bool {
        // SAFETY: the caller has removed the unique registration, detached the
        // object from tracing, and still owns the backing page/block.
        debug_assert!(matches!(
            unsafe { (*self.0.as_ptr()).kind },
            ObjKind::RetiredNative
        ));
        let drop = unsafe { self.native_vtable() }
            .drop
            .expect("registered Native Drop hook");
        let Err(panic) = catch_unwind(AssertUnwindSafe(|| unsafe { drop(self) })) else {
            return false;
        };
        discard_panic(panic);
        true
    }
}

/// Only the rooted argument range is addressable, in original bank coordinates.
/// No heap reference or payload projection is available through this view.
#[derive(Clone, Copy)]
pub(crate) struct MethodStrings<'a> {
    base: usize,
    refs: &'a [GcSlot],
}

impl<'a> MethodStrings<'a> {
    pub(crate) fn get(self, index: usize) -> Result<&'a str, GcError> {
        let offset = index.checked_sub(self.base).ok_or(GcError::InvalidSlot)?;
        let slot = self.refs.get(offset).ok_or(GcError::InvalidSlot)?;
        let ptr = slot.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: the window keeps every header live. Even a receiver alias
        // fails the String kind check on its disjoint header before any tail
        // is borrowed. String bytes are immutable for the entire heap loan.
        unsafe { ptr.string() }
    }
}

impl GcHeap {
    /// Exact live-byte charge for an upcoming inline Native allocation.
    pub(crate) fn upcoming_native_bytes<T: NativePayload>(&self) -> usize {
        self.upcoming_object_bytes(Layout::new::<NativeObject<T>>())
    }

    /// Install a Rust value inline. Traced fields must start empty and can be
    /// populated only after installation. Allocation does not run GC; the
    /// returned slot is unrooted, like `alloc_leaf`.
    pub(crate) fn alloc_native<T: NativePayload>(
        &mut self,
        tag: u16,
        payload: T,
    ) -> Result<GcSlot, GcError> {
        self.check_quarantine()?;
        if let Some(edges) = T::EDGES {
            (edges.trace)(&payload, &mut |edge| {
                if edge.0.is_null() {
                    Ok(())
                } else {
                    Err(GcError::InvalidSlot)
                }
            })?;
        }
        let vtable = &NativeObject::<T>::VTABLE;

        if vtable.drop.is_some() {
            self.finalizers
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
        }
        let (ptr, large) = self.reserve_object_storage(Layout::new::<NativeObject<T>>())?;
        // SAFETY: reservation used the complete Rust layout, including the
        // prefix and any alignment padding before/after T. It is exclusive.
        unsafe {
            ptr.0
                .cast::<NativeObject<T>>()
                .as_ptr()
                .write(NativeObject {
                    prefix: NativePrefix {
                        header: ObjHeader {
                            gc_color: if large { GC_LARGE } else { 0 },
                            kind: ObjKind::Native,
                            layout_tag: tag,
                            aux: u32::from(vtable.trace.is_some()),
                        },
                        vtable,
                    },
                    payload,
                });
        }
        if vtable.drop.is_some() {
            self.finalizers.push(ptr);
        }
        Ok(GcSlot::from_ptr(ptr))
    }

    /// Borrow a rooted, edge-free Native payload of this tag and exact Rust
    /// type. The shared heap loan prevents collection for the resulting borrow.
    pub(crate) fn borrow_native<T: NativePayload>(
        &self,
        owner: &Root,
        tag: u16,
    ) -> Result<&T, GcError> {
        let slot = self.root_slot(owner)?;
        // SAFETY: resolution checked the owner and generation of the live root.
        unsafe { self.borrow_native_slot(slot, tag) }
    }

    /// Exclusively borrow a rooted, edge-free Native payload. Traced payloads
    /// must use the scoped edit operation so whole values cannot be moved out.
    pub(crate) fn borrow_native_mut<T: NativePayload>(
        &mut self,
        owner: &Root,
        tag: u16,
    ) -> Result<&mut T, GcError> {
        let slot = self.root_slot(owner)?;
        // SAFETY: resolution checked the owner and generation of the live root.
        unsafe { self.borrow_native_slot_mut(slot, tag) }
    }

    /// # Safety
    /// Object slots must be live in this heap or leased literals.
    pub(crate) unsafe fn borrow_native_slot<T: NativePayload>(
        &self,
        slot: GcSlot,
        tag: u16,
    ) -> Result<&T, GcError> {
        // SAFETY: the caller provides liveness. The shared heap loan excludes
        // mutation and collection after the exact, edge-free type check.
        unsafe { Ok(self.checked_native_slot::<T>(slot, tag, false)?.1.as_ref()) }
    }

    /// # Safety
    /// Object slots must be live in this heap or leased literals.
    pub(crate) unsafe fn borrow_native_slot_mut<T: NativePayload>(
        &mut self,
        slot: GcSlot,
        tag: u16,
    ) -> Result<&mut T, GcError> {
        // SAFETY: the caller provides liveness. The exclusive heap loan
        // protects the checked, edge-free payload for the whole borrow.
        unsafe { Ok(self.checked_native_slot::<T>(slot, tag, false)?.1.as_mut()) }
    }

    /// Lend one edge-free payload and only immutable strings alongside it.
    ///
    /// # Safety
    /// The receiver and all object slots in `refs` must be live in this heap
    /// or leased literals for the call. `base` is the bank index of `refs[0]`.
    pub(crate) unsafe fn with_native_inputs<T: NativePayload, R>(
        &mut self,
        slot: GcSlot,
        tag: u16,
        base: usize,
        refs: &[GcSlot],
        run: impl for<'a> FnOnce(&'a mut T, MethodStrings<'a>) -> R,
    ) -> Result<R, GcError> {
        // SAFETY: the caller supplies live slots. The exclusive heap loan
        // checks the tag, exact type and absence of edges once and excludes
        // collection or another projection until both views expire.
        let payload = unsafe { self.borrow_native_slot_mut(slot, tag) }?;
        Ok(run(payload, MethodStrings { base, refs }))
    }

    fn checked_traced_native<T: NativePayload>(
        &self,
        owner: &Root,
        tag: u16,
    ) -> Result<(GcPtr, NonNull<T>), GcError> {
        let slot = self.root_slot(owner)?;
        // SAFETY: resolving the lease keeps any object header readable.
        unsafe { self.checked_native_slot(slot, tag, true) }
    }

    /// # Safety
    /// An object slot must designate its original live object in this heap
    /// (or a leased literal, which will fail the Native-kind check).
    unsafe fn checked_native_slot<T: NativePayload>(
        &self,
        slot: GcSlot,
        tag: u16,
        traced: bool,
    ) -> Result<(GcPtr, NonNull<T>), GcError> {
        self.check_quarantine()?;
        let ptr = slot.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: check kind before reading beyond the live header.
        let header = unsafe { &*ptr.0.as_ptr() };
        if !matches!(header.kind, ObjKind::Native) || header.layout_tag != tag {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: a live Native header has the initialized prefix.
        let vtable = unsafe { ptr.native_vtable() };
        if vtable.rust_type != TypeId::of::<T>() || vtable.trace.is_some() != traced {
            return Err(GcError::InvalidSlot);
        }
        let object = ptr.0.cast::<NativeObject<T>>().as_ptr();
        // SAFETY: the exact T is now established. Project only the payload,
        // so no payload loan grants access to the header or page bitmap.
        Ok((ptr, unsafe {
            NonNull::new_unchecked(&raw mut (*object).payload)
        }))
    }

    // None means actor shutdown, including while already unwinding.
    pub(in crate::heap) fn finalize_native(&mut self, collection: Option<Collection>) -> bool {
        // Partition in place: all dead payloads become untraceable before the
        // first Drop. Keep their slots occupied until the entire drain finishes.
        let start = match collection {
            Some(Collection::Minor) => self.old_finalizers,
            _ => 0,
        };
        let mut live = start;
        for index in start..self.finalizers.len() {
            let ptr = self.finalizers[index];
            // SAFETY: registrations name initialized, exclusively owned slots
            // that have not been reclaimed. During shutdown ignore mark bits.
            unsafe {
                if collection.is_some() && ptr.is_marked() {
                    self.finalizers.swap(live, index);
                    live += 1;
                } else {
                    ptr.retire_native();
                }
            }
        }
        let mut panicked = false;
        for ptr in self.finalizers.drain(live..) {
            // SAFETY: the dead suffix is detached, and both allocators retain
            // their backing storage until this method returns.
            panicked |= unsafe { ptr.finalize_retired_native() };
        }
        self.old_finalizers = live;
        panicked
    }
}

impl HandleScope<'_> {
    /// Root one installed edge without lending the traced Rust payload.
    pub(crate) fn root_traced<T: NativePayload>(
        &mut self,
        owner: &Root,
        tag: u16,
        index: usize,
    ) -> Result<Root, GcError> {
        let edges = T::EDGES.ok_or(GcError::InvalidSlot)?;
        let (_, mut payload) = self.heap.checked_traced_native::<T>(owner, tag)?;
        // SAFETY: the exclusive scope borrow protects the exact live payload.
        // Copy its edge and end the payload loan before rooting it.
        let slot = (edges.field)(unsafe { payload.as_mut() }, index)
            .ok_or(GcError::InvalidIndex)?
            .0;
        if slot.is_null() {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: the owner still roots this initialized edge in this heap.
        unsafe { self.heap.root(slot) }
    }

    /// Replace an indexed field of a rooted, traced Native payload of the
    /// given tag and exact Rust type. `None` clears the field. A replacement
    /// must be rooted in this heap, not a separately leased literal.
    ///
    /// The old slot is protected until this scope exits. Like any raw slot it
    /// carries no proof after exit; publish or root it before another safepoint.
    /// No payload reference is returned or survives to that safepoint.
    pub(crate) fn with_traced_mut<T: NativePayload>(
        &mut self,
        owner: &Root,
        tag: u16,
        index: usize,
        replacement: Option<&Root>,
    ) -> Result<GcSlot, GcError> {
        self.edit_traced::<T, _>(owner, tag, index, replacement, |scope, old| {
            // SAFETY: an installed edge is null or live in this heap.
            unsafe { scope.keep(old)? };
            Ok(old)
        })
    }

    /// Like `with_traced_mut`, but the returned lease protects the old edge
    /// beyond this heap scope. Used when VM reentry needs the heap back.
    #[cfg(test)]
    pub(crate) fn rooted_traced_mut<T: NativePayload>(
        &mut self,
        owner: &Root,
        tag: u16,
        index: usize,
        replacement: Option<&Root>,
    ) -> Result<Option<Root>, GcError> {
        self.edit_traced::<T, _>(owner, tag, index, replacement, |scope, old| {
            if old.is_null() {
                return Ok(None);
            }
            // SAFETY: the field still roots this live same-heap slot.
            unsafe { scope.heap.root(old).map(Some) }
        })
    }

    fn edit_traced<T: NativePayload, R>(
        &mut self,
        owner: &Root,
        tag: u16,
        index: usize,
        replacement: Option<&Root>,
        protect: impl FnOnce(&mut Self, GcSlot) -> Result<R, GcError>,
    ) -> Result<R, GcError> {
        let edges = T::EDGES.ok_or(GcError::InvalidSlot)?;
        let (parent, mut payload) = self.heap.checked_traced_native::<T>(owner, tag)?;
        let next = if let Some(root) = replacement {
            let slot = self.heap.root_slot(root)?;
            // SAFETY: the root keeps any object header readable. An edge could
            // outlive the root, so only inline values and owned objects qualify.
            if let Some(ptr) = slot.ptr()
                && unsafe { (*ptr.0.as_ptr()).gc_color } & GC_IMMORTAL != 0
            {
                return Err(GcError::InvalidSlot);
            }
            slot
        } else {
            GcSlot::NULL
        };
        // SAFETY: the exclusive scope borrow excludes other loans and GC.
        let field =
            (edges.field)(unsafe { payload.as_mut() }, index).ok_or(GcError::InvalidIndex)?;
        // Both protection routes only register roots. Neither can collect
        // during this loan, and a reservation failure leaves the edge intact.
        let old = protect(self, field.0)?;
        field.0 = next;
        if replacement.is_some() {
            // SAFETY: the field loan ended and the owner is still rooted.
            unsafe { self.heap.dirty.store(parent, None) };
        }
        Ok(old)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use crate::heap::{
        page::PAGE_BYTES, strings::StringLiteralPool, tests::generations::unpublished_producer,
    };

    use super::*;

    #[repr(align(32))]
    struct AlignedEdge(NativeEdge);

    // SAFETY: the only edge is both traced and projected in place.
    unsafe impl NativePayload for AlignedEdge {
        const EDGES: Option<NativeEdges<Self>> = Some(NativeEdges {
            trace: |payload, visit| {
                assert!(ptr::from_ref(payload).addr().is_multiple_of(32));
                visit(&payload.0)
            },
            field: |payload, index| (index == 0).then_some(&mut payload.0),
        });
    }

    #[test]
    fn traced_mutation_roots_the_old_inline_edge_until_scope_exit() {
        let mut heap = GcHeap::new();
        let child = heap.alloc_leaf(0, &[7]).unwrap();
        let owner = heap
            .alloc_native(13, AlignedEdge(NativeEdge::EMPTY))
            .unwrap();
        // SAFETY: both slots are fresh same-heap allocations.
        let (owner_root, child_root) =
            unsafe { (heap.root(owner).unwrap(), heap.root(child).unwrap()) };
        assert!(size_of::<NativeObject<AlignedEdge>>() <= 512);
        assert_eq!(heap.individual[0].object_ptr(), owner.ptr().unwrap());
        assert!(heap.finalizers.is_empty());
        assert!(matches!(
            heap.borrow_native_mut::<AlignedEdge>(&owner_root, 13),
            Err(GcError::InvalidSlot)
        ));
        heap.with_scope(|scope| {
            assert_eq!(
                scope.with_traced_mut::<AlignedEdge>(&owner_root, 13, 0, Some(&child_root)),
                Ok(GcSlot::NULL)
            );
        });
        drop(child_root);
        // SAFETY: the registered owner is live and its traced edge is now the
        // sole root path to child. There are no external weak entries.
        unsafe {
            assert!(heap.refs(owner).unwrap().is_empty());
            assert_eq!(heap.layout_tag(owner), Ok(13));
            let mut seen = Vec::new();
            heap.visit_edges(owner, &mut |edges| {
                seen.extend_from_slice(edges);
                Ok(())
            })
            .unwrap();
            assert_eq!(seen, [child]);
            heap.collect_with_weak(&[], |marked| assert!(marked.is_marked(child)))
                .unwrap();
        }

        let next = heap.alloc_leaf(0, &[9]).unwrap();
        // SAFETY: next is fresh and must stay live through the replacement.
        let next_root = unsafe { heap.root(next) }.unwrap();
        heap.with_scope(|scope| {
            let old = scope
                .with_traced_mut::<AlignedEdge>(&owner_root, 13, 0, Some(&next_root))
                .unwrap();
            assert_eq!(old, child);
            drop(next_root);
            // SAFETY: there are no VM roots or external weak entries. Both
            // keys are still live at this callback, before reclamation. The
            // exclusive payload loan ended in with_traced_mut, before GC.
            unsafe {
                scope.heap.minor(&[]).unwrap();
                scope
                    .collect_with_weak(&[], |marked| {
                        assert!(
                            marked.is_marked(old),
                            "the overwritten sole edge was not rooted"
                        );
                        assert!(marked.is_marked(next), "the replacement must be traced");
                    })
                    .unwrap();
                assert_eq!(scope.heap.scalars(old).unwrap(), [7]);
                assert_eq!(scope.heap.scalars(next).unwrap(), [9]);
            }
        });
        // SAFETY: the previous mark kept child alive. After scope exit it has
        // no root path, so the next mark must not retain it.
        unsafe {
            heap.collect_with_weak(&[], |marked| {
                assert!(!marked.is_marked(child));
                assert!(marked.is_marked(next));
            })
            .unwrap();
        }

        // The VM route transfers protection to a lease so it can collect or
        // reenter after releasing the heap scope and exclusive payload loan.
        let displaced = heap
            .with_scope(|scope| scope.rooted_traced_mut::<AlignedEdge>(&owner_root, 13, 0, None))
            .unwrap()
            .unwrap();
        drop(owner_root);
        // SAFETY: there are no VM roots; the lease alone protects `next`.
        unsafe { heap.collect(&[]) }.unwrap();
        assert_eq!(heap.root_slot(&displaced), Ok(next));
        // SAFETY: the registered lease still keeps `next` live.
        assert_eq!(unsafe { heap.scalars(next) }.unwrap(), [9]);
        drop(displaced);
        // SAFETY: no roots are left.
        unsafe { heap.collect(&[]) }.unwrap();
        assert_eq!(heap.live_bytes, 0);
    }

    #[test]
    fn traced_ingress_rejects_prepopulated_fields_foreign_roots_and_literals() {
        let mut heap = GcHeap::new();
        let live = heap.alloc_leaf(0, &[]).unwrap();
        // Bypass the private constructor to exercise admission with a
        // nonempty field, even though the address is live in this heap.
        let before = heap.live_bytes;
        assert_eq!(
            heap.alloc_native(13, AlignedEdge(NativeEdge(live))),
            Err(GcError::InvalidSlot)
        );
        assert_eq!(heap.live_bytes, before);
        let owner = heap
            .alloc_native(13, AlignedEdge(NativeEdge::EMPTY))
            .unwrap();
        let mut foreign = GcHeap::new();
        let their_slot = foreign.alloc_leaf(0, &[]).unwrap();
        let literals = StringLiteralPool::default();
        let literal = literals.intern("leased").unwrap();
        // SAFETY: the owner and foreign slot are live in their respective
        // heaps, and the literal lease outlives its registered root.
        let (owner, foreign_root, literal_root) = unsafe {
            (
                heap.root(owner).unwrap(),
                foreign.root(their_slot).unwrap(),
                heap.root(literal.slot()).unwrap(),
            )
        };
        heap.with_scope(|scope| {
            for root in [&foreign_root, &literal_root] {
                assert_eq!(
                    scope.with_traced_mut::<AlignedEdge>(&owner, 13, 0, Some(root)),
                    Err(GcError::InvalidSlot)
                );
            }
            assert_eq!(
                scope.with_traced_mut::<AlignedEdge>(&owner, 13, 1, None),
                Err(GcError::InvalidIndex)
            );
            assert_eq!(
                scope.with_traced_mut::<AlignedEdge>(&owner, 13, 0, None),
                Ok(GcSlot::NULL)
            );
        });
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn inline_enum_can_be_a_traced_field_but_not_a_native_owner() {
        let mut heap = GcHeap::new();
        let owner = heap
            .alloc_native(13, AlignedEdge(NativeEdge::EMPTY))
            .unwrap();
        let value = GcSlot::inline_enum(13, Some(7)).unwrap();
        // SAFETY: owner was just allocated here; value has no object lifetime.
        let (owner, root) = unsafe { (heap.root(owner).unwrap(), heap.root(value).unwrap()) };
        heap.with_scope(|scope| {
            assert_eq!(
                scope.root_traced::<AlignedEdge>(&root, 13, 0).unwrap_err(),
                GcError::InvalidSlot
            );
            assert_eq!(
                scope.with_traced_mut::<AlignedEdge>(&owner, 13, 0, Some(&root)),
                Ok(GcSlot::NULL)
            );
        });
        drop(root);
        // SAFETY: the registered owner protects its field across collection.
        unsafe { heap.collect(&[]) }.unwrap();
        let field = heap
            .with_scope(|scope| scope.root_traced::<AlignedEdge>(&owner, 13, 0))
            .unwrap();
        assert_eq!(heap.root_slot(&field), Ok(value));
    }

    #[test]
    fn native_input_window_lends_disjoint_strings_and_one_mutable_payload() {
        let mut heap = GcHeap::new();
        let counter = heap.alloc_native(13, 5_u64).unwrap();
        let text = heap
            .build_string::<GcError>(
                6,
                |_, _| Ok(()),
                |_, mut out| {
                    out.push("火灯");
                    Ok(())
                },
            )
            .unwrap();
        let literal = StringLiteralPool::default().intern("leased").unwrap();
        let refs = [text, counter, literal.slot(), text];
        heap.lease_literals(&Arc::from([literal])).unwrap();
        // SAFETY: the bank roots both fresh allocations across collection;
        // the literal lease outlives the window. No other objects are needed.
        unsafe { heap.collect(&refs) }.unwrap();
        // SAFETY: all slots survived the collection above. The receiver alias
        // must be rejected as text without touching the borrowed payload.
        unsafe {
            heap.with_native_inputs(counter, 13, 7, &refs, |value: &mut u64, strings| {
                let first = strings.get(7).unwrap();
                *value += first.len() as u64;
                for index in [6, 8, 11] {
                    assert_eq!(strings.get(index), Err(GcError::InvalidSlot));
                }
                let second = strings.get(9).unwrap();
                assert!(ptr::eq(first, strings.get(10).unwrap()));
                *value += second.len() as u64;
                assert_eq!((first, second), ("火灯", "leased"));
            })
        }
        .unwrap();
        // SAFETY: only the receiver is needed across this collection. Its
        // registered root also permits another borrow after the window ends.
        let root = unsafe { heap.root(counter) }.unwrap();
        unsafe { heap.collect(&[]) }.unwrap();
        assert_eq!(*heap.borrow_native::<u64>(&root, 13).unwrap(), 17);
    }

    #[test]
    fn native_input_window_rejects_wrong_tag_type_kind_and_traced_receivers() {
        let mut heap = GcHeap::new();
        let counter = heap.alloc_native(13, 5_u64).unwrap();
        let traced = heap
            .alloc_native(13, AlignedEdge(NativeEdge::EMPTY))
            .unwrap();
        let leaf = heap.alloc_leaf(13, &[]).unwrap();
        // SAFETY: all allocations are fresh and no collection intervenes.
        unsafe {
            for (slot, tag) in [(counter, 14), (traced, 13), (leaf, 13), (GcSlot::NULL, 13)] {
                assert_eq!(
                    heap.with_native_inputs::<u64, ()>(slot, tag, 0, &[], |_, _| unreachable!()),
                    Err(GcError::InvalidSlot)
                );
            }
            assert_eq!(
                heap.with_native_inputs::<i64, ()>(counter, 13, 0, &[], |_, _| unreachable!()),
                Err(GcError::InvalidSlot)
            );
            assert_eq!(
                heap.with_native_inputs::<AlignedEdge, ()>(
                    traced,
                    13,
                    0,
                    &[],
                    |_, _| unreachable!()
                ),
                Err(GcError::InvalidSlot)
            );
        }
    }

    #[test]
    fn edge_free_borrows_check_the_nominal_tag_and_exact_rust_type() {
        struct Counter(u64);

        struct OtherCounter(u64);

        // SAFETY: this payload holds only a scalar.
        unsafe impl NativePayload for Counter {
            const EDGES: Option<NativeEdges<Self>> = None;
        }

        // SAFETY: this payload holds only a scalar.
        unsafe impl NativePayload for OtherCounter {
            const EDGES: Option<NativeEdges<Self>> = None;
        }

        let mut heap = GcHeap::new();
        let one = heap.alloc_native(13, Counter(2)).unwrap();
        let other = heap.alloc_native(13, OtherCounter(17)).unwrap();
        // SAFETY: both slots are fresh same-heap allocations.
        let (one, other) = unsafe { (heap.root(one).unwrap(), heap.root(other).unwrap()) };
        assert!(matches!(
            heap.borrow_native::<Counter>(&one, 20),
            Err(GcError::InvalidSlot)
        ));
        assert!(matches!(
            heap.borrow_native::<Counter>(&other, 13),
            Err(GcError::InvalidSlot)
        ));
        assert!(matches!(
            heap.borrow_native_mut::<OtherCounter>(&one, 13),
            Err(GcError::InvalidSlot)
        ));
        heap.borrow_native_mut::<Counter>(&one, 13).unwrap().0 += 5;
        // SAFETY: only the two registered roots are needed after collection.
        unsafe { heap.collect(&[]) }.unwrap();
        assert_eq!(heap.borrow_native::<Counter>(&one, 13).unwrap().0, 7);
        assert_eq!(
            heap.borrow_native::<OtherCounter>(&other, 13).unwrap().0,
            17
        );
    }

    #[repr(align(32))]
    struct CountDrop(Arc<AtomicUsize>);

    impl Drop for CountDrop {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    // SAFETY: the payload holds no managed edges and Drop is a counter update.
    unsafe impl NativePayload for CountDrop {
        const EDGES: Option<NativeEdges<Self>> = None;
    }

    #[repr(align(32))]
    struct FallibleTrace {
        child: NativeEdge,
        fail: Arc<AtomicUsize>,
        _count: CountDrop,
    }

    // SAFETY: the only edge is visited before any unwind and stays in place.
    unsafe impl NativePayload for FallibleTrace {
        const EDGES: Option<NativeEdges<Self>> = Some(NativeEdges {
            trace: |payload, visit| {
                visit(&payload.child)?;
                let countdown =
                    payload
                        .fail
                        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
                assert!(countdown != Ok(1), "trace unwind");
                Ok(())
            },
            field: |payload, index| (index == 0).then_some(&mut payload.child),
        });
    }

    #[test]
    fn unrooted_old_native_trace_unwind_keeps_dirty_work_and_finalizers() {
        let mut heap = GcHeap::new();
        let drops = Arc::new(AtomicUsize::new(0));
        let fail = Arc::new(AtomicUsize::new(0));
        let payload = || FallibleTrace {
            child: NativeEdge::EMPTY,
            fail: fail.clone(),
            _count: CountDrop(drops.clone()),
        };
        let owner = heap.alloc_native(5, payload()).unwrap();
        let small = heap.alloc_native(6, CountDrop(drops.clone())).unwrap();
        // SAFETY: both owners are fresh. Only the registered root is used
        // after the first stop. No slots are read after their reclamation.
        unsafe {
            let root = heap.root(owner).unwrap();
            let pair = heap.alloc(0, &[small, small], &[]).unwrap();
            heap.minor(&[pair]).unwrap();
            heap.start_mark(&[pair], 1).unwrap();
            assert!(heap.phase.marking());
            let child = heap.alloc_leaf(0, &[7]).unwrap();
            let child_root = heap.root(child).unwrap();
            heap.with_scope(|scope| {
                scope
                    .with_traced_mut::<FallibleTrace>(&root, 5, 0, Some(&child_root))
                    .unwrap();
            });
            drop((root, child_root));
            let retained = heap.live_bytes();
            heap.alloc_native(5, payload()).unwrap();
            heap.alloc_native(6, CountDrop(drops.clone())).unwrap();
            let before = heap.live_bytes();
            // During Mark interrupt the production dirty scan after it
            // discovered the child. Interrupt the independent walk on retry.
            for visit in [2, 1] {
                fail.store(visit, Ordering::Relaxed);
                let error = catch_unwind(AssertUnwindSafe(|| heap.minor(&[]))).unwrap_err();
                assert_eq!(error.downcast_ref::<&str>(), Some(&"trace unwind"));
                assert!(!heap.phase.marking());
                assert_eq!(heap.live_bytes(), before);
                assert_eq!(drops.load(Ordering::Relaxed), 0);
            }
            heap.minor(&[]).unwrap();
            assert_eq!(heap.live_bytes(), retained);
            assert_eq!(drops.load(Ordering::Relaxed), 2);
            heap.collect(&[]).unwrap();
            assert_eq!(heap.live_bytes(), 0);
        }
        drop(heap);
        assert_eq!(drops.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn failed_native_reservation_drops_only_the_unpublished_value() {
        let drops = Arc::new(AtomicUsize::new(0));
        let mut heap = GcHeap::new();
        heap.fail_object_allocation = true;
        let result = heap.alloc_native(0, CountDrop(drops.clone()));
        assert_eq!(result, Err(GcError::AllocationFailure));
        assert!(heap.finalizers.is_empty());
        assert_eq!(heap.live_bytes, 0);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        heap.alloc_native(0, CountDrop(drops.clone())).unwrap();
        // SAFETY: nothing needs to survive this collection.
        unsafe { heap.collect(&[]).unwrap() };
        drop(heap);
        assert_eq!(drops.load(Ordering::Relaxed), 2);
    }

    thread_local! {
        static RETIRING: Cell<Option<[GcPtr; 2]>> = const { Cell::new(None) };
    }

    struct SweepProbe {
        observations: Arc<AtomicUsize>,
        panics: bool,
    }

    impl Drop for SweepProbe {
        fn drop(&mut self) {
            let retired = RETIRING.get().unwrap();
            let mut sibling = GcHeap::new();
            let replacement_page = probe_page(&mut sibling);
            if retired.iter().all(|p| {
                page_addr(*p) != replacement_page
                    // SAFETY: the test lends only the still-allocated header,
                    // disjoint from the exclusive payload borrow passed to Drop.
                    && matches!(unsafe { (*p.0.as_ptr()).kind }, ObjKind::RetiredNative)
            }) {
                self.observations.fetch_add(1, Ordering::Relaxed);
            }
            assert!(!self.panics, "injected finalizer panic");
        }
    }

    // SAFETY: there are no managed edges in the payload. The test observes the
    // disjoint headers without resolving any edge and allocates in another heap.
    unsafe impl NativePayload for SweepProbe {
        const EDGES: Option<NativeEdges<Self>> = None;
    }

    fn page_addr(ptr: GcPtr) -> usize {
        ptr.addr() & !(PAGE_BYTES - 1)
    }

    fn probe_page(heap: &mut GcHeap) -> usize {
        // Force the same small-page class as the dead Native objects.
        let scalars =
            [0; (size_of::<NativeObject<SweepProbe>>() - size_of::<ObjHeader>()).div_ceil(8)];
        page_addr(heap.alloc_leaf(0, &scalars).unwrap().ptr().unwrap())
    }

    #[test]
    fn collection_detaches_before_drop_and_quarantines_after_draining() {
        let mut heap = GcHeap::new();
        let observations = Arc::new(AtomicUsize::new(0));
        let dead = [true, false].map(|panics| {
            heap.alloc_native(
                0,
                SweepProbe {
                    observations: observations.clone(),
                    panics,
                },
            )
            .unwrap()
            .ptr()
            .unwrap()
        });
        // SAFETY: both probes are fresh. Drop their only roots after promotion.
        unsafe { heap.minor(&dead.map(GcSlot::from_ptr)) }.unwrap();
        let drops = Arc::new(AtomicUsize::new(0));
        let survivor = heap.alloc_native(0, CountDrop(drops.clone())).unwrap();
        // SAFETY: the survivor is freshly allocated in this heap.
        let root = unsafe { heap.root(survivor) }.unwrap();
        let leaf = heap.alloc_leaf(0, &[]).unwrap();
        RETIRING.set(Some(dead));
        // SAFETY: the root is registered and the leaf is fresh. Weak
        // observations use both dead slots only before sweep.
        let result = unsafe {
            heap.collect_with_weak(&[leaf], |marked| {
                assert!(marked.is_marked(survivor));
                for ptr in dead {
                    assert!(!marked.is_marked(GcSlot::from_ptr(ptr)));
                    assert!(matches!((*ptr.0.as_ptr()).kind, ObjKind::Native));
                }
            })
        };
        RETIRING.set(None);
        assert_eq!(result, Err(GcError::NativeFinalizerPanicked));
        assert_eq!(observations.load(Ordering::Relaxed), 2);
        assert_eq!(drops.load(Ordering::Relaxed), 0);
        assert_eq!(heap.root_slot(&root), Err(GcError::NativeFinalizerPanicked));
        // The leaf's page still has free slots below the GC threshold.
        assert!(
            heap.reserve_existing(0, heap.reservation_ceiling())
                .is_none()
        );
        assert_eq!(
            heap.alloc_leaf(0, &[]),
            Err(GcError::NativeFinalizerPanicked)
        );
        assert_eq!(
            unsafe { heap.collect(&[]) },
            Err(GcError::NativeFinalizerPanicked)
        );
        // Only the leaf page remains after draining both retired payloads.
        // The over-aligned survivor owns an individual block.
        assert_eq!(heap.classes.work_pages(Collection::Full), 1);
        drop(heap);
        assert_eq!(drops.load(Ordering::Relaxed), 1);
    }

    struct PanicDrop {
        _count: CountDrop,
    }

    impl Drop for PanicDrop {
        fn drop(&mut self) {
            panic!("injected shutdown finalizer panic");
        }
    }

    // SAFETY: no managed edges or heap calls, including during unwind.
    unsafe impl NativePayload for PanicDrop {
        const EDGES: Option<NativeEdges<Self>> = None;
    }

    #[test]
    fn young_finalizer_panic_commits_survivors_before_quarantine() {
        let mut heap = GcHeap::with_limit(4096);
        let drops = Arc::new(AtomicUsize::new(0));
        let page = heap.alloc_native(0, CountDrop(drops.clone())).unwrap();
        let block = heap
            .alloc_native(
                5,
                FallibleTrace {
                    child: NativeEdge::EMPTY,
                    fail: Arc::default(),
                    _count: CountDrop(drops.clone()),
                },
            )
            .unwrap();
        // SAFETY: both fresh payloads become unreachable at Major start.
        unsafe {
            heap.minor(&[page, block]).unwrap();
            heap.start_mark(&[], 1).unwrap();
        }
        assert!(heap.phase.sweeping());
        assert_eq!(drops.load(Ordering::Relaxed), 2);
        assert!(heap.live_bytes() > 0);
        heap.alloc_native(
            0,
            PanicDrop {
                _count: CountDrop(drops.clone()),
            },
        )
        .unwrap();
        let keep = heap.alloc_native(0, CountDrop(drops.clone())).unwrap();
        heap.alloc_native(0, CountDrop(drops.clone())).unwrap();
        // SAFETY: only the fresh middle slot remains rooted.
        assert_eq!(
            unsafe { heap.minor(&[keep]) },
            Err(GcError::NativeFinalizerPanicked)
        );
        assert!(!heap.phase.sweeping());
        assert_eq!(heap.live_bytes(), heap.upcoming_native_bytes::<CountDrop>());
        assert_eq!(drops.load(Ordering::Relaxed), 4);
        assert_eq!(
            heap.alloc_leaf(0, &[]),
            Err(GcError::NativeFinalizerPanicked)
        );
        drop(heap);
        assert_eq!(drops.load(Ordering::Relaxed), 5);
    }

    #[test]
    fn major_quarantine_drains_frozen_storage_before_a_verifier_unwind() {
        for earlier_failure in [false, true] {
            let mut heap = GcHeap::new();
            let drops = Arc::new(AtomicUsize::new(0));
            let fail = Arc::new(AtomicUsize::new(0));
            let retain = heap
                .alloc_native(
                    5,
                    FallibleTrace {
                        child: NativeEdge::EMPTY,
                        fail: fail.clone(),
                        _count: CountDrop(drops.clone()),
                    },
                )
                .unwrap();
            let charge = heap.live_bytes();
            let owner = heap
                .alloc_native(
                    0,
                    PanicDrop {
                        _count: CountDrop(drops.clone()),
                    },
                )
                .unwrap();
            let block = heap.alloc_leaf(0, &[0; 80]).unwrap();
            let released = Arc::new(AtomicUsize::new(0));
            let mut roots = vec![retain, owner, block];
            if earlier_failure {
                roots.push(
                    heap.alloc_pending_future(unpublished_producer(&released))
                        .unwrap(),
                );
            }
            // SAFETY: promote every owner, then keep only the first.
            // No young destructor can cause the failure during the Minor.
            unsafe {
                heap.minor(&roots).unwrap();
                // Visit once during marking, once in the precommit snapshot
                // and fail during independent reinspection of the survivor.
                fail.store(3, Ordering::Relaxed);
                let error =
                    catch_unwind(AssertUnwindSafe(|| heap.start_mark(&[retain], 1))).unwrap_err();
                if earlier_failure {
                    assert_eq!(
                        error.downcast_ref::<String>().map(String::as_str),
                        Some("cold producer drop 0")
                    );
                } else {
                    assert_eq!(error.downcast_ref::<&str>(), Some(&"trace unwind"));
                }
                assert_eq!(fail.load(Ordering::Relaxed), 0);
                assert_eq!(
                    released.load(Ordering::Relaxed),
                    usize::from(earlier_failure)
                );
            }
            assert_eq!(drops.load(Ordering::Relaxed), 1);
            assert!(!heap.phase.sweeping());
            assert_eq!(heap.live_bytes(), charge);
            assert_eq!(heap.major_retained, charge);
            assert_eq!(heap.baseline, charge);
            assert_eq!(
                heap.alloc_leaf(0, &[]),
                Err(GcError::NativeFinalizerPanicked)
            );
            drop(heap);
            assert_eq!(drops.load(Ordering::Relaxed), 2);
        }
    }

    #[test]
    fn actor_destruction_finishes_finalizers_during_unwind() {
        let drops = Arc::new(AtomicUsize::new(0));
        let result = catch_unwind(|| {
            let mut heap = GcHeap::new();
            let old = heap
                .alloc_native(
                    0,
                    PanicDrop {
                        _count: CountDrop(drops.clone()),
                    },
                )
                .unwrap();
            let dead = heap.alloc_native(0, CountDrop(drops.clone())).unwrap();
            // SAFETY: keep the panicking owner alive in frozen storage.
            unsafe {
                heap.minor(&[old, dead]).unwrap();
                heap.start_mark(&[old], 1).unwrap();
            }
            assert!(heap.phase.sweeping());
            assert_eq!(drops.load(Ordering::Relaxed), 1);
            heap.alloc_native(0, CountDrop(drops.clone())).unwrap();
            panic!("outer panic");
        });
        assert_eq!(
            result.unwrap_err().downcast_ref::<&str>(),
            Some(&"outer panic")
        );
        assert_eq!(drops.load(Ordering::Relaxed), 3);
    }
}
