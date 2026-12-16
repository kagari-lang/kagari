//! Fixed-length array conversion for owned collections. Only complete arrays
//! escape conversion, and a decoder observes one snapshot of the input edges.

use std::sync::Arc;

use kagari_exec::heap::ArrayKind;
use kagari_types::ty::{Ty, TyKind};

use crate::{
    heap::{GcError, arrays::ArrayInit, roots::Root},
    vm::{Fault, Returned, TypedRoot},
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
        let kind = ArrayKind::for_element(&item);
        let mut next = |scope: &mut Self| -> Result<DtoValue, Fault> {
            scope.execution.check_cancel()?;
            let value = values.next().ok_or(Fault::InvalidAggregateLayout)?;
            let child = encode(value, scope, depth + 1)?;
            child.check(&item)?;
            Ok(child)
        };
        let root = if kind == ArrayKind::Ref {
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
            // Fill private zeroed scalar storage directly, including packed
            // bytes. No wider per-element staging buffer is required.
            let execution = &mut self.execution;
            let slot = execution
                .heap
                .alloc_array(kind, count, |heap, bytes| {
                    // SAFETY: the live argument banks and conversion roots cover
                    // every edge at this allocation safepoint.
                    unsafe {
                        execution
                            .scratch
                            .poll_heap(heap, &execution.image.code, bytes)
                    }
                })
                .map_err(allocation_error)?;
            // SAFETY: no safepoint separates allocation from rooting.
            let root = unsafe { execution.heap.root(slot) }?;
            for index in 0..count as usize {
                let DtoValue::Scalar { bits, .. } = element(index, next(self))? else {
                    return Err(Fault::InvalidAggregateLayout);
                };
                // SAFETY: this private rooted array has the exact element
                // kind just checked. The nonmoving heap preserves its slot
                // through child conversions and checks the index and bits.
                let write = unsafe { self.execution.heap.array_set_scalar(slot, index, bits) };
                element(index, write.map_err(Fault::from))?;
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
        if ArrayKind::for_element(&item) == ArrayKind::Ref {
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
                // SAFETY: the bits were read from this exact scalar bank.
                let child = unsafe { self.execution.dto_child(&item, Returned::Scalar(bits)) };
                let child = element(index, child)?;
                output.push(element(index, decode(child, self, depth + 1))?);
            }
        }
        Ok(output)
    }
}
