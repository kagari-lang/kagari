//! Physical storage shared by fixed arrays and opaque foundation buffers.
//! The caller proves exact element identity, access rights and edge liveness.
//! A Host proxy is an ordinary managed edge; moving it grants no payload access.
//! No operation lends a tail or roots a returned slot across a safepoint.

use std::alloc::Layout;

use crate::scalar::Scalar;
use kagari_exec::{
    heap::ArrayKind,
    layout::storage::{PackedEnum, Product},
};

use super::{
    GcError, GcHeap, GcSlot,
    page::{Classes, SLOT_SIZES},
    storage::arrays::ArrayLayout,
};

#[cfg(test)]
mod tests;

pub(super) fn admits(kind: ArrayKind, bits: u64) -> bool {
    match kind {
        ArrayKind::Never | ArrayKind::Ref | ArrayKind::Wide | ArrayKind::Product => false,
        ArrayKind::Unit => <()>::decode(bits).is_some(),
        ArrayKind::Bool => bool::decode(bits).is_some(),
        ArrayKind::Char => char::decode(bits).is_some(),
        ArrayKind::I8 => i8::decode(bits).is_some(),
        ArrayKind::I16 => i16::decode(bits).is_some(),
        ArrayKind::I32 => i32::decode(bits).is_some(),
        ArrayKind::U8 => u8::decode(bits).is_some(),
        ArrayKind::U16 => u16::decode(bits).is_some(),
        ArrayKind::U32 => u32::decode(bits).is_some(),
        ArrayKind::F32 => f32::decode(bits).is_some(),
        ArrayKind::I64 | ArrayKind::U64 | ArrayKind::F64 => true,
    }
}

// The caller has validated the selected variant, payload and inactive
// words. Reserve code zero for a hole before committing any byte move.
#[inline]
pub(super) fn admits_wide([tag, _]: [u64; 2]) -> bool {
    tag < u64::from(u8::MAX)
}

/// One incoming value, not a root. The caller keeps managed inputs live.
pub(crate) enum ArrayValue {
    Scalar(u64),
    /// Keep the ordinal beside the discriminant so scalar and reference
    /// inputs still fit a two-register argument on 64-bit targets.
    Wide(u8, u64),
    Ref(GcSlot),
}

const _: () = assert!(size_of::<ArrayValue>() <= 16);

impl ArrayValue {
    #[inline]
    pub(crate) fn wide([tag, bits]: [u64; 2]) -> Result<Self, GcError> {
        let ordinal = u8::try_from(tag).map_err(|_| GcError::InvalidSlot)?;
        Ok(Self::Wide(ordinal, bits))
    }

    /// Encode a logical reference before the first mutation of a physical tail.
    #[inline]
    pub(crate) fn element_ref(child: GcSlot, packed: Option<PackedEnum>) -> Result<Self, GcError> {
        match packed {
            Some(layout) => child
                .to_packed(layout)
                .map(Self::Scalar)
                .ok_or(GcError::InvalidSlot),
            None => Ok(Self::Ref(child)),
        }
    }
}

/// Complete inputs for a fixed array. Only private storage may contain holes.
#[derive(Clone, Copy)]
pub(crate) enum ArrayInit<'a> {
    Scalars(ArrayKind, &'a [u64]),
    Refs(&'a [GcSlot]),
    RepeatScalar(ArrayKind, u64, u32),
    /// Interleaved ordinal and payload words in the verified scalar bank.
    Wide(&'a [[u64; 2]]),
    RepeatWide([u64; 2], u32),
    RepeatRef(GcSlot, u32),
}

impl GcHeap {
    /// Reserve a new Buffer only if the ordinary allocation poll is a no-op.
    /// Never share even an empty Buffer. The caller roots the fresh object.
    pub(crate) fn try_new_buffer(
        &mut self,
        kind: ArrayKind,
        count: u64,
        ceiling: usize,
    ) -> Option<*mut u8> {
        // SAFETY: zero scalars and vacant slots introduce no edges.
        unsafe { self.try_array(kind, u32::try_from(count).ok()?, None, ceiling) }
    }

    /// Fill an existing slot only. Even a zero-length repeat needs a valid
    /// element and a fresh header. Root the result before any safepoint.
    #[inline]
    pub(crate) fn try_repeat_scalar(
        &mut self,
        kind: ArrayKind,
        bits: u64,
        count: u64,
        ceiling: usize,
    ) -> Option<*mut u8> {
        let count = u32::try_from(count).ok()?;
        if !admits(kind, bits) {
            return None;
        }
        let init = ArrayInit::RepeatScalar(kind, bits, count);
        // SAFETY: the exact scalar layout and checked seed introduce no edges.
        unsafe { self.try_array(kind, count, Some(init), ceiling) }
    }

    /// # Safety
    /// The input must be an exact element: an immediate, a live reference
    /// in this actor or a leased literal. Root the result before any safepoint.
    #[inline]
    pub(crate) unsafe fn try_repeat_ref(
        &mut self,
        value: GcSlot,
        count: u64,
        ceiling: usize,
    ) -> Option<*mut u8> {
        let count = u32::try_from(count).ok()?;
        if value.is_null() {
            return None;
        }
        let init = ArrayInit::RepeatRef(value, count);
        // SAFETY: the input stays live through this noncollecting fill.
        unsafe { self.try_array(ArrayKind::Ref, count, Some(init), ceiling) }
    }

    // The initializer must match this exact layout. Only an existing slot
    // below the collection threshold can be consumed without publishing roots.
    // Keep the leaf's known element kind and initializer visible through
    // layout, reservation and fill, even when the length is dynamic.
    #[inline(always)]
    unsafe fn try_array(
        &mut self,
        kind: ArrayKind,
        count: u32,
        init: Option<ArrayInit<'_>>,
        ceiling: usize,
    ) -> Option<*mut u8> {
        let layout = ArrayLayout::new(kind, count).ok()?;
        let class = Classes::class_for(layout.allocation().ok()?)?;
        let ptr = self.reserve_existing(class, ceiling)?;
        let slot = ptr.uninitialized();
        // SAFETY: initialization cannot fail after the reservation commits.
        unsafe { layout.initialize(ptr, false, init) };
        Some(slot)
    }

    /// Allocate zero scalars or vacant slots. Never has only the empty layout.
    /// `poll` is the actor's allocation safepoint. Keep all inputs in live banks
    /// or scoped roots; install the result in a reserved root before polling again.
    pub(crate) fn alloc_array<E: From<GcError>>(
        &mut self,
        kind: ArrayKind,
        count: u32,
        poll: impl FnOnce(&mut Self, usize) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        // SAFETY: zero initialization introduces no edges.
        unsafe { self.allocate_array(ArrayLayout::new(kind, count), None, poll) }
    }

    /// Buffers start vacant. A fixed array stays private until all its
    /// scalar products have been written. Neither layout contains GC edges.
    pub(crate) fn alloc_product_array<E: From<GcError>>(
        &mut self,
        plan: &Product,
        count: u32,
        buffer: bool,
        poll: impl FnOnce(&mut Self, usize) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        // SAFETY: initialize the entire tail, including any occupancy bits.
        unsafe { self.allocate_array(ArrayLayout::product(plan, count, buffer), None, poll) }
    }

    /// # Safety
    /// Inputs must match the exact element type. All edges must be live in
    /// this actor or leased literals and stay rooted across `poll`. Publish
    /// the returned slot before any further safepoint.
    pub(crate) unsafe fn init_array<E: From<GcError>>(
        &mut self,
        init: ArrayInit<'_>,
        poll: impl FnOnce(&mut Self, usize) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        let (kind, count) = match init {
            ArrayInit::Scalars(kind, values)
                if !matches!(kind, ArrayKind::Ref | ArrayKind::Wide | ArrayKind::Product)
                    && values.iter().all(|&bits| admits(kind, bits)) =>
            {
                (kind, values.len())
            }
            ArrayInit::Refs(values) if !values.iter().any(|slot| slot.is_null()) => {
                (ArrayKind::Ref, values.len())
            }
            ArrayInit::RepeatScalar(kind, bits, count) if admits(kind, bits) => {
                (kind, count as usize)
            }
            ArrayInit::Wide(pairs) if pairs.iter().copied().all(admits_wide) => {
                (ArrayKind::Wide, pairs.len())
            }
            ArrayInit::RepeatWide(value, count) if admits_wide(value) => {
                (ArrayKind::Wide, count as usize)
            }
            ArrayInit::RepeatRef(slot, count) if !slot.is_null() => {
                (ArrayKind::Ref, count as usize)
            }
            _ => return Err(GcError::InvalidSlot.into()),
        };
        let count = u32::try_from(count).map_err(|_| GcError::LayoutOverflow)?;
        // SAFETY: the shape was derived from these exact, rooted inputs.
        unsafe { self.allocate_array(ArrayLayout::new(kind, count), Some(init), poll) }
    }

    /// Account for the physical tail before borrowing the reference window
    /// for noncollecting initialization.
    pub(crate) fn upcoming_array_bytes(
        &self,
        kind: ArrayKind,
        count: u32,
    ) -> Result<usize, GcError> {
        Ok(self.array_pressure(ArrayLayout::new(kind, count)?.allocation()?))
    }

    fn array_pressure(&self, layout: Layout) -> usize {
        // Large blocks contribute pressure even on unbounded heaps.
        let size = layout.size();
        if size > SLOT_SIZES[SLOT_SIZES.len() - 1] {
            size
        } else {
            self.upcoming_object_bytes(layout)
        }
    }

    // The initializer must match the layout and retain its inputs through poll.
    unsafe fn allocate_array<E: From<GcError>>(
        &mut self,
        layout: Result<ArrayLayout, GcError>,
        init: Option<ArrayInit<'_>>,
        poll: impl FnOnce(&mut Self, usize) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        // Preserve the pre-allocation safepoint even on target layout overflow.
        let layout = layout.and_then(|shape| Ok((shape.allocation()?, shape)));
        let upcoming = layout
            .as_ref()
            .map_or(0, |(layout, _)| self.array_pressure(*layout));
        poll(self, upcoming)?;
        let (storage, layout) = layout?;
        let (ptr, large) = self.reserve_object_storage(storage)?;
        // SAFETY: the reservation fits this exact tail. Initialization cannot
        // fail, collect or reenter after the collector has taken ownership.
        unsafe { layout.initialize(ptr, large, init) };
        Ok(GcSlot::from_ptr(ptr))
    }

    /// # Safety
    /// `slot` must be live in this actor for the duration of the access.
    pub(crate) unsafe fn array_len(&self, slot: GcSlot) -> Result<usize, GcError> {
        Ok(unsafe { slot.array() }?.len)
    }

    /// Check a half-open range before decoding a staged element.
    /// # Safety
    /// `slot` must be live in this actor for the duration of the access.
    pub(crate) unsafe fn array_range(
        &self,
        slot: GcSlot,
        start: usize,
        count: usize,
    ) -> Result<(), GcError> {
        unsafe { slot.array()? }.range(start, count)
    }

    /// Check an element before polling for a managed result or prefix copy.
    /// # Safety
    /// The verified product array or Buffer must be live in this actor.
    pub(crate) unsafe fn array_occupied(&self, slot: GcSlot, index: usize) -> Result<(), GcError> {
        unsafe { slot.array()?.occupied(index) }
    }

    /// # Safety
    /// The rooted product array or Buffer must have this exact element type.
    /// The output is disjoint scratch, never a loan of the payload.
    pub(crate) unsafe fn array_product(
        &self,
        slot: GcSlot,
        index: usize,
        plan: &Product,
        words: &mut [u64],
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.product(index, plan, words) }
    }

    /// Shift right and insert a complete element, or replace when count is zero.
    /// # Safety
    /// The live array or Buffer must be writable and have this exact layout.
    /// The disjoint input must be an admitted value of the element type.
    pub(crate) unsafe fn array_insert_product(
        &mut self,
        slot: GcSlot,
        start: usize,
        count: usize,
        plan: &Product,
        words: &[u64],
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.insert_product(start, count, plan, words) }
    }

    /// # Safety
    /// As for `array_insert_product`, for every element of the live target.
    pub(crate) unsafe fn array_fill_product(
        &mut self,
        slot: GcSlot,
        plan: &Product,
        words: &[u64],
    ) -> Result<(), GcError> {
        let array = unsafe { slot.array()? };
        unsafe { array.fill_product(0, array.len, plan, words) }
    }

    /// # Safety
    /// The live target must be writable. For a nonempty range the plan and
    /// disjoint input must meet the requirements of `array_insert_product`.
    pub(crate) unsafe fn array_fill_product_range(
        &mut self,
        slot: GcSlot,
        start: usize,
        count: usize,
        plan: &Product,
        words: &[u64],
    ) -> Result<(), GcError> {
        let array = unsafe { slot.array()? };
        array.range(start, count)?;
        if count == 0 {
            return Ok(());
        }
        unsafe { array.fill_product(start, count, plan, words) }
    }

    /// # Safety
    /// The caller owns exclusive access to the rooted [u8] tail. Only a
    /// disjoint immutable String loan or local encoding may supply bytes.
    pub(crate) unsafe fn write_bytes(
        &self,
        slot: GcSlot,
        at: usize,
        source: &[u8],
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.write_bytes(at, source) }
    }

    /// # Safety
    /// `slot` must be live in this actor and have the verified scalar element type.
    #[inline]
    pub(crate) unsafe fn array_scalar(&self, slot: GcSlot, index: usize) -> Result<u64, GcError> {
        unsafe { slot.array()?.scalar(index) }
    }

    /// Return the ordinal and all payload bits. A hole is `InvalidSlot`.
    /// # Safety
    /// The live receiver must have the linked wide element layout.
    #[inline]
    pub(crate) unsafe fn array_wide(
        &self,
        slot: GcSlot,
        index: usize,
    ) -> Result<[u64; 2], GcError> {
        unsafe { slot.array()?.wide(index) }
    }

    /// A hole is `InvalidSlot`, not an inline enum or a Script value.
    /// # Safety
    /// The receiver must be live in this actor. Root the result before any
    /// safepoint or replacement that could remove its last edge.
    #[inline]
    pub(crate) unsafe fn array_ref(&self, slot: GcSlot, index: usize) -> Result<GcSlot, GcError> {
        unsafe { slot.array()?.reference(index) }
    }

    /// Read a logical reference. Packed elements are immutable immediates.
    /// # Safety
    /// The live receiver has the linked layout. Publish any returned edge
    /// before the next safepoint or replacement.
    #[inline]
    pub(crate) unsafe fn array_element_ref(
        &self,
        slot: GcSlot,
        index: usize,
        packed: Option<PackedEnum>,
    ) -> Result<GcSlot, GcError> {
        let Some(layout) = packed else {
            return unsafe { self.array_ref(slot, index) };
        };
        let bits = unsafe { self.array_scalar(slot, index) }?;
        GcSlot::from_packed(layout, bits).ok_or(GcError::InvalidSlot)
    }

    /// # Safety
    /// The caller must own mutable access to this live, exact scalar storage.
    #[inline]
    pub(crate) unsafe fn array_set_scalar(
        &mut self,
        slot: GcSlot,
        index: usize,
        bits: u64,
    ) -> Result<(), GcError> {
        unsafe {
            slot.array()?
                .insert(index, 0, ArrayValue::Scalar(bits), &mut self.dirty)
        }
    }

    /// # Safety
    /// The live, writable receiver has the exact wide element layout.
    /// The caller has validated the complete pair against that layout.
    #[inline]
    pub(crate) unsafe fn array_set_wide(
        &mut self,
        slot: GcSlot,
        index: usize,
        value: [u64; 2],
    ) -> Result<(), GcError> {
        unsafe {
            slot.array()?
                .insert(index, 0, ArrayValue::wide(value)?, &mut self.dirty)
        }
    }

    /// # Safety
    /// The receiver must be live and writable. The exact child must be an
    /// immediate, a live reference in this actor or a leased literal.
    #[inline]
    pub(crate) unsafe fn array_set_ref(
        &mut self,
        slot: GcSlot,
        index: usize,
        child: GcSlot,
    ) -> Result<(), GcError> {
        unsafe {
            slot.array()?
                .insert(index, 0, ArrayValue::Ref(child), &mut self.dirty)
        }
    }

    /// # Safety
    /// The live receiver must be writable with this exact layout. The child
    /// must match the packed codec or satisfy the edge contract of `array_set_ref`.
    #[inline]
    pub(crate) unsafe fn array_set_element_ref(
        &mut self,
        slot: GcSlot,
        index: usize,
        child: GcSlot,
        packed: Option<PackedEnum>,
    ) -> Result<(), GcError> {
        match packed {
            Some(layout) => {
                let bits = child.to_packed(layout).ok_or(GcError::InvalidSlot)?;
                unsafe { self.array_set_scalar(slot, index, bits) }
            }
            None => unsafe { self.array_set_ref(slot, index, child) },
        }
    }

    /// # Safety
    /// The writable receiver and exact input must stay live through the store.
    /// Reference inputs follow the edge contract of `array_set_ref`.
    #[inline]
    pub(crate) unsafe fn array_set_value(
        &mut self,
        slot: GcSlot,
        index: usize,
        value: ArrayValue,
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.insert(index, 0, value, &mut self.dirty) }
    }

    /// # Safety
    /// The array and element must meet the same layout, access and liveness
    /// requirements as `array_set_value`.
    pub(crate) unsafe fn array_fill(
        &mut self,
        slot: GcSlot,
        value: ArrayValue,
    ) -> Result<(), GcError> {
        let array = unsafe { slot.array()? };
        unsafe { array.fill(0, array.len, value, &mut self.dirty) }
    }

    /// # Safety
    /// The live target must be writable. For a nonempty range the input
    /// must meet the layout and liveness requirements of `array_set_value`.
    pub(crate) unsafe fn array_fill_range(
        &mut self,
        slot: GcSlot,
        start: usize,
        count: usize,
        value: ArrayValue,
    ) -> Result<(), GcError> {
        let array = unsafe { slot.array()? };
        array.range(start, count)?;
        if count == 0 {
            return Ok(());
        }
        unsafe { array.fill(start, count, value, &mut self.dirty) }
    }

    /// Copy physical slots, including holes. Both ranges are checked before mutation.
    /// # Safety
    /// Both slots must be live in this actor, with identical verified element
    /// types and writable destination. Only a Buffer may receive holes.
    /// A published fixed array may only copy from another complete array.
    pub(crate) unsafe fn array_copy(
        &mut self,
        src: GcSlot,
        from: usize,
        dst: GcSlot,
        to: usize,
        count: usize,
    ) -> Result<(), GcError> {
        unsafe {
            src.array()?
                .copy_to(from, dst.array()?, to, count, &mut self.dirty)
        }
    }

    /// Exchange physical slots, including holes, without exposing either as a value.
    /// # Safety
    /// `slot` must be a live, writable Buffer in this actor.
    pub(crate) unsafe fn array_swap(
        &mut self,
        slot: GcSlot,
        left: usize,
        right: usize,
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.swap(left, right, &mut self.dirty) }
    }

    /// Shift `count` slots right and replace `start` in a single commit.
    /// # Safety
    /// The receiver and input must meet the requirements of `array_set_value`.
    /// Only a private Buffer may shift successors (`count != 0`).
    pub(crate) unsafe fn array_shift_right(
        &mut self,
        slot: GcSlot,
        start: usize,
        count: usize,
        value: ArrayValue,
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.insert(start, count, value, &mut self.dirty) }
    }

    /// Remove `start`, shifting `count` successors left and vacating the last
    /// slot for managed, product or inline enum elements.
    /// # Safety
    /// `slot` must be a live, writable Buffer in this actor.
    pub(crate) unsafe fn array_shift_left(
        &mut self,
        slot: GcSlot,
        start: usize,
        count: usize,
        packed_enum: bool,
    ) -> Result<(), GcError> {
        unsafe {
            slot.array()?
                .remove(start, count, packed_enum, &mut self.dirty)
        }
    }

    /// Vacate managed slots, products and inline enums. Ordinary scalars retain their bits.
    /// # Safety
    /// `slot` must be a live, writable Buffer in this actor, not a fixed array.
    pub(crate) unsafe fn array_release(
        &mut self,
        slot: GcSlot,
        start: usize,
        count: usize,
        packed_enum: bool,
    ) -> Result<(), GcError> {
        unsafe { slot.array()?.release(start, count, packed_enum) }
    }
}
