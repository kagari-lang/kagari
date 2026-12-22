//! Fixed-length array conversion for owned collections. Only complete arrays
//! escape conversion, and a decoder observes one snapshot of the input edges.

use std::sync::Arc;

use kagari_exec::heap::ArrayKind;
use kagari_types::ty::{Ty, TyKind};

use crate::{
    heap::{GcError, GcSlot, arrays::ArrayInit, roots::Root},
    vm::{Fault, Returned, TypedRoot, arrays::array_fault},
};

use super::{DtoAncestor, DtoMember, DtoValue, at_member, types::Conversion};

fn reserve<T>(len: usize) -> Result<Vec<T>, Fault> {
    let mut items = Vec::new();
    items
        .try_reserve_exact(len)
        .map_err(|_| Fault::AllocationFailure)?;
    Ok(items)
}

fn element<T>(index: usize, result: Result<T, Fault>) -> Result<T, Fault> {
    result.map_err(|cause| at_member(cause, DtoMember::Element(index)))
}

fn allocation_error(error: Fault) -> Fault {
    match error {
        Fault::Heap(GcError::LayoutOverflow) => Fault::ArrayTooLong,
        error => error,
    }
}

impl Conversion<'_, '_> {
    pub(super) fn pack<I: ExactSizeIterator>(
        &mut self,
        item: Ty,
        mut values: I,
        depth: usize,
        mut encode: impl FnMut(I::Item, &mut Self, usize) -> Result<DtoValue, Fault>,
    ) -> Result<DtoValue, Fault> {
        self.node(depth)?;
        let count = u32::try_from(values.len()).map_err(|_| Fault::ArrayTooLong)?;
        self.check_count(count as usize, depth + 1)?;
        // The conversion may belong to a retained call. Its declaration
        // determines the element layout even without a Script constructor.
        let storage = self.descriptors.storage_layouts.array(&item);
        let mut next = |scope: &mut Self| -> Result<DtoValue, Fault> {
            scope.execution.check_cancel()?;
            let value = values.next().ok_or(Fault::InvalidAggregateLayout)?;
            let child = encode(value, scope, depth + 1)?;
            child.check(&item)?;
            Ok(child)
        };
        let root = if storage.physical() == ArrayKind::Ref {
            // Keep the inputs alive through all subsequent conversions. An
            // ordinary reference array cannot expose uninitialized slots.
            let mut roots = reserve(count as usize)?;
            for index in 0..count as usize {
                let DtoValue::Ref(root, _) = element(index, next(self))? else {
                    return Err(Fault::InvalidAggregateLayout);
                };
                roots.push(root);
            }
            self.pack_refs(&roots)?
        } else {
            // Fill private scalar storage directly, including inline
            // enums. No wider per-element staging buffer is required.
            let slot = self
                .execution
                .allocate_array_storage(storage, count, false)?;
            // SAFETY: no safepoint separates allocation from rooting.
            let root = unsafe { self.execution.heap.root(slot) }?;
            for index in 0..count as usize {
                let child = element(index, next(self))?;
                // SAFETY: the private array stays rooted across each
                // conversion. Only exact scalar fields enter this tail.
                let write = match child {
                    DtoValue::Scalar { bits, .. } if storage.logical() != ArrayKind::Ref => {
                        unsafe { self.execution.heap.array_set_scalar(slot, index, bits) }
                            .map_err(Fault::from)
                    }
                    DtoValue::Ref(child, _) if storage.logical() == ArrayKind::Ref => {
                        let edge = element(
                            index,
                            self.execution
                                .heap
                                .root_slot(child.root())
                                .map_err(Fault::from),
                        )?;
                        unsafe {
                            self.execution.insert_array_ref(
                                slot,
                                index,
                                0,
                                edge,
                                storage,
                                array_fault,
                            )
                        }
                    }
                    _ => Err(Fault::Heap(GcError::InvalidSlot)),
                };
                element(index, write)?;
            }
            root
        };
        if values.next().is_some() {
            return Err(Fault::InvalidAggregateLayout);
        }
        Ok(DtoValue::from_root(TypedRoot {
            ty: Ty::array(Box::new(item)),
            root,
        }))
    }

    fn pack_refs(&mut self, roots: &[TypedRoot]) -> Result<Root, Fault> {
        let execution = &mut self.execution;
        let mut slots = reserve(roots.len())?;
        for (index, root) in roots.iter().enumerate() {
            execution.check_cancel()?;
            let slot = element(
                index,
                execution.heap.root_slot(root.root()).map_err(Fault::from),
            )?;
            element(index, execution.check_parkable(&[slot], false))?;
            element(index, execution.reject_host_storage(&[slot]))?;
            slots.push(slot);
        }
        // SAFETY: every exact input is rooted in this actor through the poll.
        // Both the inputs and the execution's ordinary roots remain live until
        // the result is rooted, with no safepoint after allocation.
        unsafe {
            let array = execution
                .heap
                .init_array(ArrayInit::Refs(&slots), |heap, bytes| {
                    execution
                        .scratch
                        .poll_heap(heap, &execution.image.code, bytes)
                })
                .map_err(allocation_error)?;
            Ok(execution.heap.root(array)?)
        }
    }

    pub(super) fn unpack<T>(
        &mut self,
        item: Ty,
        value: DtoValue,
        depth: usize,
        mut decode: impl FnMut(DtoValue, &mut Self, usize) -> Result<T, Fault>,
    ) -> Result<Vec<T>, Fault> {
        self.node(depth)?;
        let DtoValue::Ref(root, parent) = value else {
            return Err(Fault::InvalidAggregateLayout);
        };
        if !matches!(root.ty().kind(), TyKind::Array(ty) if ty.as_ref() == &item) {
            return Err(Fault::InvalidAggregateLayout);
        }
        self.check_ancestry(&root, parent.as_deref())?;
        let slot = self.execution.heap.root_slot(root.root())?;
        // SAFETY: the typed array root belongs to this actor.
        let len = unsafe { self.execution.heap.array_len(slot) }?;
        self.check_count(len, depth + 1)?;
        self.execution.check_parkable(&[slot], false)?;
        let mut output = reserve(len)?;
        let storage = self.descriptors.storage_layouts.array(&item);
        if storage.physical() == ArrayKind::Ref {
            let parent = Arc::new(DtoAncestor { root, parent });
            let mut children = reserve(len)?;
            for index in 0..len {
                self.execution.check_cancel()?;
                // SAFETY: the ancestry owns the array. Its checked element
                // type is exact and each edge stays live until individually
                // rooted, before any visitor can replace that edge.
                let mut child = unsafe {
                    let edge = self.execution.heap.array_ref(slot, index);
                    let edge = element(index, edge.map_err(Fault::from))?;
                    element(index, self.execution.dto_child(&item, Returned::Ref(edge)))?
                };
                if let DtoValue::Ref(_, ancestry) = &mut child {
                    *ancestry = Some(Arc::clone(&parent));
                }
                children.push(child);
            }
            for (index, child) in children.into_iter().enumerate() {
                self.execution.check_cancel()?;
                output.push(element(index, decode(child, self, depth + 1))?);
            }
        } else if let Some(layout) = storage.wide() {
            // Preserve the snapshot contract even if the first visitor
            // mutates a later element. No edge or boxed leaf is retained
            // for the full snapshot. Materialize only the current child.
            let mut snapshot = reserve(len)?;
            for index in 0..len {
                self.execution.check_cancel()?;
                // SAFETY: the array root retains this exact wide layout.
                let pair = unsafe { self.execution.heap.array_wide(slot, index) };
                snapshot.push(element(index, pair.map_err(Fault::from))?);
            }
            for (index, pair) in snapshot.into_iter().enumerate() {
                self.execution.check_cancel()?;
                let leaf = element(index, self.execution.box_array_pair(layout, pair))?;
                // SAFETY: register the fresh child before any safepoint.
                let child = unsafe { self.execution.dto_child(&item, Returned::Ref(leaf)) };
                let child = element(index, child)?;
                output.push(element(index, decode(child, self, depth + 1))?);
            }
        } else {
            let mut snapshot = reserve(len)?;
            for index in 0..len {
                self.execution.check_cancel()?;
                // SAFETY: the input owns this exact scalar array for the
                // whole snapshot. No visitor can replace an element yet.
                let bits = unsafe { self.execution.heap.array_scalar(slot, index) };
                snapshot.push(element(index, bits.map_err(Fault::from))?);
            }
            for (index, bits) in snapshot.into_iter().enumerate() {
                self.execution.check_cancel()?;
                // Packed elements have no edges. Recreate one immediate
                // at a time from the snapshot, even if a visitor mutates
                // the array through another alias between reads.
                let value = match storage.packed() {
                    Some(layout) => Returned::Ref(element(
                        index,
                        GcSlot::from_packed(layout, bits).ok_or(Fault::Heap(GcError::InvalidSlot)),
                    )?),
                    None => Returned::Scalar(bits),
                };
                // SAFETY: the snapshot holds exact scalars or checked immediates.
                let child = unsafe { self.execution.dto_child(&item, value) };
                let child = element(index, child)?;
                output.push(element(index, decode(child, self, depth + 1))?);
            }
        }
        Ok(output)
    }
}
