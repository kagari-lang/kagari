//! Complete values at a frame transfer. These small snapshots are not GC
//! roots. Keep the supplying frame, staged area or registered owner alive
//! until the whole destination has been written.
use crate::{
    heap::{GcHeap, GcSlot},
    vm::{Fault, scratch::Registers},
};
use kagari_exec::{
    abi::representation::valid_scalar_bits,
    layout::frame::{Case, Layout, Offset, Part, WORDS, Width},
};

#[derive(Clone, Copy)]
pub(in crate::vm) struct Value {
    pub(in crate::vm) roots: [GcSlot; WORDS],
    pub(in crate::vm) scalars: [u64; WORDS],
}

impl Value {
    pub(in crate::vm) const EMPTY: Self = Self {
        roots: [GcSlot::NULL; WORDS],
        scalars: [0; WORDS],
    };

    #[inline]
    pub(in crate::vm) fn load(
        start: Offset,
        width: Width,
        refs: &[GcSlot],
        scalars: &[u64],
    ) -> Self {
        let mut value = Self::EMPTY;
        let end = start.plus(width);
        value.roots[..usize::from(width.roots)].copy_from_slice(&refs[start.roots..end.roots]);
        value.scalars[..usize::from(width.scalars)]
            .copy_from_slice(&scalars[start.scalars..end.scalars]);
        value
    }

    #[inline]
    pub(in crate::vm) fn store(self, start: Offset, width: Width, to: &mut Registers<'_>) {
        let end = start.plus(width);
        to.refs[start.roots..end.roots].copy_from_slice(&self.roots[..usize::from(width.roots)]);
        to.scalars[start.scalars..end.scalars]
            .copy_from_slice(&self.scalars[..usize::from(width.scalars)]);
    }

    pub(super) fn field(&self, first: Width, width: Width) -> Self {
        Self::load(
            Offset::default().plus(first),
            width,
            &self.roots,
            &self.scalars,
        )
    }

    pub(super) fn insert(&mut self, first: Width, width: Width, value: Self) {
        value.store(
            Offset::default().plus(first),
            width,
            &mut Registers {
                refs: &mut self.roots,
                scalars: &mut self.scalars,
            },
        );
    }

    /// The input has the declared type of a verified, rooted boundary
    /// argument or result. Validate the whole tail before publishing anything.
    pub(in crate::vm) fn unpack(
        heap: &GcHeap,
        layout: &Layout,
        root: GcSlot,
    ) -> Result<Self, Fault> {
        let mut inline = 0;
        // SAFETY: the input stays live in its owner throughout these
        // non-collecting reads, including every recursive descent.
        let (tag, roots, scalars) = unsafe { heap.unpack_parts(root, layout.tagged, &mut inline)? };
        let case = layout.case(tag).ok_or(Fault::InvalidAggregateLayout)?;
        if roots.len() != usize::from(case.tail.roots)
            || scalars.len() != usize::from(case.tail.scalars)
        {
            return Err(Fault::InvalidAggregateLayout);
        }
        let mut value = Self::EMPTY;
        if layout.tagged {
            value.scalars[0] = u64::from(tag);
        }
        for field in &case.fields {
            match &field.part {
                Part::Root => {
                    let slot = roots[usize::from(field.tail.roots)];
                    if slot.is_null() {
                        return Err(Fault::InvalidAggregateLayout);
                    }
                    value.roots[usize::from(field.first.roots)] = slot;
                }
                Part::Scalar(ty) => {
                    let bits = scalars[usize::from(field.tail.scalars)];
                    if !valid_scalar_bits(*ty, bits) {
                        return Err(Fault::InvalidAggregateLayout);
                    }
                    value.scalars[usize::from(field.first.scalars)] = bits;
                }
                Part::Value(child) => {
                    let root = roots[usize::from(field.tail.roots)];
                    value.insert(field.first, child.width, Self::unpack(heap, child, root)?);
                }
            }
        }
        Ok(value)
    }

    /// Validate and unpack directly into `start` without a 48-byte intermediate
    /// copy on flat variants (no nested `Part::Value` fields).
    #[inline(never)]
    pub(in crate::vm) fn unpack_into(
        heap: &GcHeap,
        layout: &Layout,
        root: GcSlot,
        start: Offset,
        to: &mut Registers<'_>,
    ) -> Result<(), Fault> {
        let mut inline = 0;
        // SAFETY: the input stays live in its owner throughout these reads.
        let (tag, roots, scalars) = unsafe { heap.unpack_parts(root, layout.tagged, &mut inline)? };
        let case = layout.case(tag).ok_or(Fault::InvalidAggregateLayout)?;
        if roots.len() != usize::from(case.tail.roots)
            || scalars.len() != usize::from(case.tail.scalars)
        {
            return Err(Fault::InvalidAggregateLayout);
        }
        // Validate every field before mutating any destination bank slot.
        let mut nested = false;
        for field in &case.fields {
            match &field.part {
                Part::Root => {
                    if roots[usize::from(field.tail.roots)].is_null() {
                        return Err(Fault::InvalidAggregateLayout);
                    }
                }
                Part::Scalar(ty) => {
                    if !valid_scalar_bits(*ty, scalars[usize::from(field.tail.scalars)]) {
                        return Err(Fault::InvalidAggregateLayout);
                    }
                }
                Part::Value(_) => {
                    nested = true;
                    break;
                }
            }
        }
        if nested {
            let value = Self::unpack(heap, layout, root)?;
            value.store(start, layout.width, to);
            return Ok(());
        }
        // Clear inactive root slots of wider alternatives so GC never sees stale edges.
        let root_slots = usize::from(layout.width.roots);
        if root_slots != 0 {
            to.refs[start.roots..start.roots + root_slots].fill(GcSlot::NULL);
        }
        if layout.tagged {
            to.scalars[start.scalars] = u64::from(tag);
        }
        for field in &case.fields {
            match &field.part {
                Part::Root => {
                    to.refs[start.roots + usize::from(field.first.roots)] =
                        roots[usize::from(field.tail.roots)];
                }
                Part::Scalar(_) => {
                    to.scalars[start.scalars + usize::from(field.first.scalars)] =
                        scalars[usize::from(field.tail.scalars)];
                }
                Part::Value(_) => unreachable!("nested handled above"),
            }
        }
        Ok(())
    }

    fn selected(self, layout: &Layout) -> Result<(u16, &Case), Fault> {
        let tag = if layout.tagged {
            u16::try_from(self.scalars[0]).map_err(|_| Fault::InvalidAggregateLayout)?
        } else {
            0
        };
        Ok((tag, layout.case(tag).ok_or(Fault::InvalidAggregateLayout)?))
    }

    /// Count the complete materialization before the first allocation.
    /// Allocation itself never collects, including nested tail allocation.
    pub(super) fn charge(self, heap: &GcHeap, layout: &Layout) -> Result<usize, Fault> {
        let (_, case) = self.selected(layout)?;
        if layout.tagged && case.fields.is_empty() && usize::BITS == 64 {
            return Ok(0);
        }
        let mut bytes =
            heap.upcoming_tail_bytes(usize::from(case.tail.roots), usize::from(case.tail.scalars))?;
        for field in &case.fields {
            if let Part::Value(child) = &field.part {
                bytes = bytes
                    .checked_add(self.field(field.first, child.width).charge(heap, child)?)
                    .ok_or(Fault::InvalidAggregateLayout)?;
            }
        }
        Ok(bytes)
    }

    /// The outer owner remains rooted until the result reaches its new
    /// owner. Do not insert a poll between recursive allocations.
    pub(in crate::vm) fn pack(self, heap: &mut GcHeap, layout: &Layout) -> Result<GcSlot, Fault> {
        let (tag, case) = self.selected(layout)?;
        if layout.tagged
            && case.fields.is_empty()
            && let Some(immediate) = GcSlot::inline_enum(tag, None)
        {
            return Ok(immediate);
        }
        let mut tail = Self::EMPTY;
        for field in &case.fields {
            let r = usize::from(field.tail.roots);
            match &field.part {
                Part::Scalar(_) => {
                    tail.scalars[usize::from(field.tail.scalars)] =
                        self.scalars[usize::from(field.first.scalars)];
                }
                Part::Root => {
                    let value = self.roots[usize::from(field.first.roots)];
                    if value.is_null() {
                        return Err(Fault::InvalidAggregateLayout);
                    }
                    tail.roots[r] = value;
                }
                Part::Value(child) => {
                    tail.roots[r] = self.field(field.first, child.width).pack(heap, child)?;
                }
            }
        }
        let refs = &tail.roots[..usize::from(case.tail.roots)];
        let scalars = &tail.scalars[..usize::from(case.tail.scalars)];
        // SAFETY: original edges are live in the supplying bank or debugger
        // root. No collection has intervened since producing any child.
        Ok(unsafe {
            if layout.tagged {
                heap.alloc(tag, refs, scalars)
            } else {
                heap.alloc_tuple(refs, scalars)
            }
        }?)
    }
}
