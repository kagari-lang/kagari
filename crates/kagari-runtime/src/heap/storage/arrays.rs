//! Array headers, checked tail layout and short, actor-exclusive projections.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::{
    alloc::Layout,
    mem::{self, MaybeUninit},
    ptr, slice,
};

use crate::{
    heap::{
        GcError, GcHeap, GcSlot,
        arrays::{ArrayInit, ArrayValue, admits},
        barrier::Remembered,
    },
    scalar::ArrayElement,
};
use kagari_exec::{
    heap::{ArrayKind, CARD_SHIFT, PRODUCT_DATA},
    layout::storage::Product,
};

use super::{GC_LARGE, GcPtr, HEADER_SIZE, ObjHeader, ObjKind};

// A product array stores the stride, never an installation or application
// index. Layout bounds the stride by isize::MAX, leaving the high bit for
// Buffer occupancy. The bitmap immediately follows the payload.
const BUFFER: u64 = 1 << 63;
pub(in crate::heap) const CARD_SLOTS: usize = 1 << CARD_SHIFT;
const _: () = assert!(HEADER_SIZE + size_of::<u64>() == PRODUCT_DATA as usize);

// Every payload bit is significant. Byte alignment keeps the stride
// at nine even across odd addresses, without forming unaligned u64s.
#[repr(C)]
#[derive(Clone, Copy)]
struct WideElement {
    payload: [u8; 8],
    code: u8,
}

impl WideElement {
    // admits_wide ran before the allocation or mutation was committed.
    #[inline]
    fn encode([tag, bits]: [u64; 2]) -> Self {
        Self {
            payload: bits.to_ne_bytes(),
            code: tag as u8 + 1,
        }
    }

    #[inline]
    fn decode(self) -> Result<[u64; 2], GcError> {
        let tag = self.code.checked_sub(1).ok_or(GcError::InvalidSlot)?;
        Ok([u64::from(tag), u64::from_ne_bytes(self.payload)])
    }
}

pub(in crate::heap) struct ArrayLayout {
    payload: Layout,
    kind: ArrayKind,
    count: u32,
    product: u64,
}

impl ArrayLayout {
    #[inline]
    pub(in crate::heap) fn new(kind: ArrayKind, count: u32) -> Result<Self, GcError> {
        if kind == ArrayKind::Product || (kind == ArrayKind::Never && count != 0) {
            return Err(GcError::InvalidSlot);
        }
        // Typed tails use the same representation for sizing and filling.
        let len = count as usize;
        let tail = match kind {
            ArrayKind::Ref => Layout::array::<GcSlot>(len),
            ArrayKind::Wide => {
                assert_eq!(kind.width(), size_of::<WideElement>());
                Layout::array::<WideElement>(len)
            }
            _ => {
                let width = kind.width();
                let bytes = width.checked_mul(len).ok_or(GcError::LayoutOverflow)?;
                Layout::from_size_align(bytes, width.max(1))
            }
        }
        .map_err(|_| GcError::LayoutOverflow)?;
        let (layout, offset) = Layout::new::<ObjHeader>()
            .extend(tail)
            .map_err(|_| GcError::LayoutOverflow)?;
        debug_assert_eq!(offset, HEADER_SIZE);
        Ok(Self {
            payload: layout.pad_to_align(),
            kind,
            count,
            product: 0,
        })
    }

    pub(in crate::heap) fn product(
        plan: &Product,
        count: u32,
        buffer: bool,
    ) -> Result<Self, GcError> {
        let len = count as usize;
        let occupancy = if buffer { len.div_ceil(8) } else { 0 };
        let bytes = plan
            .stride()
            .checked_mul(len)
            .and_then(|n| n.checked_add(occupancy))
            .ok_or(GcError::LayoutOverflow)?;
        let payload = Layout::from_size_align(bytes, plan.alignment())
            .map_err(|_| GcError::LayoutOverflow)?;
        let (layout, offset) = Layout::new::<ObjHeader>()
            .extend(Layout::new::<u64>())
            .and_then(|(prefix, _)| prefix.extend(payload))
            .map_err(|_| GcError::LayoutOverflow)?;
        if offset != PRODUCT_DATA as usize {
            return Err(GcError::LayoutOverflow);
        }
        Ok(Self {
            payload: layout.pad_to_align(),
            kind: ArrayKind::Product,
            count,
            product: plan.stride() as u64 | if buffer { BUFFER } else { 0 },
        })
    }

    pub(in crate::heap) fn allocation(&self) -> Result<Layout, GcError> {
        if self.kind != ArrayKind::Ref || (self.count as usize) < CARD_SLOTS {
            return Ok(self.payload);
        }
        let cards = Layout::array::<u8>((self.count as usize).div_ceil(CARD_SLOTS))
            .map_err(|_| GcError::LayoutOverflow)?;
        let (layout, _) = self
            .payload
            .extend(cards)
            .map_err(|_| GcError::LayoutOverflow)?;
        Ok(layout.pad_to_align())
    }

    pub(super) fn header(&self, large: bool) -> ObjHeader {
        ObjHeader {
            gc_color: if large { GC_LARGE } else { 0 },
            kind: ObjKind::Array,
            layout_tag: self.kind as u16,
            aux: self.count,
        }
    }

    // The caller owns this exact reservation, with matching, validated inputs.
    // Let typed callers discard unrelated tail formats before code generation.
    #[inline(always)]
    pub(in crate::heap) unsafe fn initialize(
        self,
        ptr: GcPtr,
        large: bool,
        init: Option<ArrayInit<'_>>,
    ) {
        let len = self.count as usize;
        let data = ptr.at::<u8>(HEADER_SIZE);
        // SAFETY: the header is disjoint from the aligned, exclusively owned
        // tail. Nothing observes it until every slot has been initialized.
        unsafe {
            ptr.0.as_ptr().write(self.header(large));
            if self.kind == ArrayKind::Ref && len >= CARD_SLOTS {
                ptr.cards(len).write_bytes(0, len.div_ceil(CARD_SLOTS));
            }
            match init {
                None if self.kind == ArrayKind::Ref => fill(data, len, GcSlot::NULL),
                None if self.kind == ArrayKind::Product => {
                    data.cast::<u64>().write(self.product);
                    let start = PRODUCT_DATA as usize;
                    ptr.at::<u8>(start)
                        .write_bytes(0, self.payload.size() - start);
                }
                None => data.write_bytes(0, len * self.kind.width()),
                Some(ArrayInit::Refs(values)) => {
                    ptr::copy_nonoverlapping(values.as_ptr(), data.cast(), len)
                }
                // Keep the vectorized slice fill for individual allocations.
                Some(ArrayInit::RepeatRef(value, _)) if large => fill(data, len, value),
                Some(ArrayInit::RepeatRef(value, _)) => repeat_page_refs(data.cast(), len, value),
                Some(ArrayInit::Wide(pairs)) => {
                    let elements = data.cast::<WideElement>();
                    for (index, &pair) in pairs.iter().enumerate() {
                        elements.add(index).write(WideElement::encode(pair));
                    }
                }
                Some(ArrayInit::RepeatWide(value, _)) => {
                    fill(data, len, WideElement::encode(value))
                }
                Some(ArrayInit::RepeatScalar(_, bits, _)) => {
                    fill_scalar(data, len, self.kind, bits)
                }
                Some(ArrayInit::Scalars(_, values)) => {
                    let width = self.kind.width();
                    for (index, &bits) in values.iter().enumerate() {
                        write_bits(data, width, index, bits);
                    }
                }
            }
        }
    }
}

// The caller owns an aligned, possibly uninitialized tail of `len` reference slots.
// Equal stores may overlap while the array is private. Always write whole
// slots so the fill preserves reference provenance and tagged immediates.
#[inline]
unsafe fn repeat_page_refs(data: *mut GcSlot, len: usize, value: GcSlot) {
    // SAFETY: first, middle and last cover lengths 1–3. For longer tails
    // every group starts at or before len - 4. The last one ends exactly
    // at len, including when it overlaps the preceding group.
    unsafe {
        if len < 4 {
            if len != 0 {
                data.write(value);
                data.add(len / 2).write(value);
                data.add(len - 1).write(value);
            }
            return;
        }
        let mut offset = 0;
        while offset < len - 4 {
            data.add(offset).cast::<[GcSlot; 4]>().write([value; 4]);
            offset += 4;
        }
        data.add(len - 4).cast::<[GcSlot; 4]>().write([value; 4]);
    }
}

// `data` points to exclusive, aligned storage for `len` possibly uninitialized T.
unsafe fn fill<T: Copy>(data: *mut u8, len: usize, value: T) {
    unsafe { slice::from_raw_parts_mut(data.cast::<MaybeUninit<T>>(), len) }
        .fill(MaybeUninit::new(value));
}

// The caller has exclusive access to a tail of this exact kind and length.
unsafe fn fill_scalar(data: *mut u8, len: usize, kind: ArrayKind, bits: u64) {
    unsafe {
        match kind.width() {
            0 => (),
            1 => fill(data, len, bits as u8),
            2 => fill(data, len, bits as u16),
            4 => fill(data, len, bits as u32),
            8 => fill(data, len, bits),
            _ => unreachable!("scalar width"),
        }
    }
}

// The index must be in range and the width must match the scalar layout.
#[inline]
unsafe fn write_bits(data: *mut u8, width: usize, index: usize, bits: u64) {
    // SAFETY: typed stores truncate in native byte order, including on big-endian targets.
    unsafe {
        match width {
            0 => (),
            1 => data.add(index).write(bits as u8),
            2 => data.cast::<u16>().add(index).write(bits as u16),
            4 => data.cast::<u32>().add(index).write(bits as u32),
            8 => data.cast::<u64>().add(index).write(bits),
            _ => unreachable!("scalar width"),
        }
    }
}

impl GcPtr {
    // ArrayLayout checked the entire tail, including the last partial card.
    unsafe fn cards(self, len: usize) -> *mut u8 {
        unsafe { self.at::<GcSlot>(HEADER_SIZE).add(len).cast() }
    }

    /// The caller owns this reference array and has just written
    /// a nonempty, in-bounds destination range. A swap supplies two ranges.
    pub(in crate::heap) unsafe fn dirty_cards(self, start: usize, count: usize) {
        let len = unsafe { (*self.0.as_ptr()).aux as usize };
        if len < CARD_SLOTS {
            return;
        }
        let first = start >> CARD_SHIFT;
        let end = (start + count).div_ceil(CARD_SLOTS);
        // SAFETY: the destination range proves both card offsets.
        unsafe {
            self.cards(len).add(first).write_bytes(1, end - first);
        }
    }

    // The physical tag alone is insufficient. A small array has no tail.
    pub(in crate::heap) unsafe fn card_tail(self) -> Option<(*mut u8, usize)> {
        // SAFETY: the caller owns the initialized object.
        let header = unsafe { self.0.as_ref() };
        if (header.aux as usize) < CARD_SLOTS
            || !matches!(header.kind, ObjKind::Array)
            || header.layout_tag != ArrayKind::Ref as u16
        {
            return None;
        }
        let len = header.aux as usize;
        Some((unsafe { self.cards(len) }, len.div_ceil(CARD_SLOTS)))
    }

    /// Keep the live parent stopped. No concurrent card mutation or reset.
    pub(in crate::heap) unsafe fn card_bytes<'a>(self) -> Option<&'a [u8]> {
        let (bytes, count) = unsafe { self.card_tail()? };
        Some(unsafe { slice::from_raw_parts(bytes, count) })
    }

    /// The stopped heap owns the live parent and all its metadata.
    pub(in crate::heap) unsafe fn clear_cards(self) -> usize {
        if let Some((bytes, count)) = unsafe { self.card_tail() } {
            unsafe { bytes.write_bytes(0, count) };
            return count;
        }
        0
    }
}

/// A projection lasts only for a single non-collecting heap operation.
pub(in crate::heap) struct Array {
    parent: GcPtr,
    kind: ArrayKind,
    pub(in crate::heap) len: usize,
}

// Resolve the payload only when doing a range operation or product access.
// Scalar, enum and managed single-slot transfers keep their fixed offsets.
struct Slots {
    data: *mut u8,
    stride: usize,
    bitmap: *mut u8,
}

impl Slots {
    // All bit operations use a previously admitted range in the live tail.
    // A fixed array is always complete when available as a copy source.
    unsafe fn present(&self, index: usize) -> bool {
        self.bitmap.is_null()
            || unsafe { self.bitmap.add(index / 8).read() & (1 << (index % 8)) != 0 }
    }

    unsafe fn set(&self, index: usize, present: bool) {
        if !self.bitmap.is_null() {
            let mask = 1 << (index % 8);
            // SAFETY: the caller owns this in-bounds initialized bitmap byte.
            unsafe {
                let byte = self.bitmap.add(index / 8);
                let old = byte.read();
                byte.write(if present { old | mask } else { old & !mask });
            }
        }
    }

    unsafe fn clear(&self, mut start: usize, end: usize) {
        if self.bitmap.is_null() {
            return;
        }
        // Only the partial boundary bytes require a read-modify-write.
        // SAFETY: start..end lies in the exclusively owned Buffer.
        unsafe {
            while start < end && !start.is_multiple_of(8) {
                self.set(start, false);
                start += 1;
            }
            let bytes = (end - start) / 8;
            self.bitmap.add(start / 8).write_bytes(0, bytes);
            for i in start + bytes * 8..end {
                self.set(i, false);
            }
        }
    }

    // Both ranges must fit, with identical strides and exclusive tail access.
    #[inline]
    unsafe fn move_slots(&self, from: usize, dst: &Self, to: usize, count: usize) {
        let width = self.stride;
        #[cfg(feature = "jit-dump")]
        jit_metrics::record(|c| c.copied_bytes += count * width);
        // SAFETY: both byte ranges fit their checked layouts. Untyped memmove
        // preserves provenance even for overlapping GcSlots.
        unsafe {
            ptr::copy(
                self.data.add(from * width),
                dst.data.add(to * width),
                count * width,
            )
        };
        if dst.bitmap.is_null() {
            return;
        }
        // Preserve unrelated bits in each boundary byte. Move backwards
        // for overlapping right shifts, even when both bits share a byte.
        let copy_bit = |i| unsafe { dst.set(to + i, self.present(from + i)) };
        if self.bitmap == dst.bitmap && from < to {
            for i in (0..count).rev() {
                copy_bit(i);
            }
        } else {
            let mut next = 0;
            if !self.bitmap.is_null() && (from | to).is_multiple_of(8) {
                // SAFETY: whole bytes of a left move or disjoint copy do
                // not overwrite the source of the remaining partial byte.
                next = count / 8 * 8;
                unsafe { ptr::copy(self.bitmap.add(from / 8), dst.bitmap.add(to / 8), count / 8) };
            }
            for i in next..count {
                copy_bit(i);
            }
        }
    }
}

impl GcSlot {
    // The caller keeps the allocation live and controls access to its tail.
    #[inline]
    pub(in crate::heap) unsafe fn array(self) -> Result<Array, GcError> {
        let ptr = self.ptr().ok_or(GcError::InvalidSlot)?;
        let header = unsafe { ptr.0.as_ref() };
        if !matches!(header.kind, ObjKind::Array) {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: only ArrayLayout::initialize writes ObjKind::Array, with
        // an unmodified repr(u16) ArrayKind. This is not an artifact tag.
        let kind = unsafe { mem::transmute::<u16, ArrayKind>(header.layout_tag) };
        Ok(Array {
            parent: ptr,
            kind,
            len: header.aux as usize,
        })
    }

    /// # Safety
    /// The live slot must denote a complete fixed array. The physical
    /// kind alone cannot distinguish it from private Buffer storage.
    pub(crate) unsafe fn numeric_tail<T: ArrayElement>(self) -> Result<*mut [T], GcError> {
        let array = unsafe { self.array() }?;
        if array.kind != T::KIND {
            return Err(GcError::InvalidSlot);
        }
        // ArrayLayout checks the extent and aligns the tail to its width
        // even at length zero. Only actor allocations have array headers.
        Ok(ptr::slice_from_raw_parts_mut(
            array.data().cast(),
            array.len,
        ))
    }
}

impl GcHeap {
    /// # Safety
    /// Keep the complete numeric array rooted and immutable during the loan.
    pub(crate) unsafe fn array_slice<T: ArrayElement>(
        &self,
        slot: GcSlot,
    ) -> Result<&[T], GcError> {
        // SAFETY: the caller protects the exact tail against aliasing writes.
        Ok(unsafe { &*slot.numeric_tail()? })
    }

    /// # Safety
    /// Keep the complete numeric array rooted and exclusively accessible.
    pub(crate) unsafe fn array_slice_mut<T: ArrayElement>(
        &mut self,
        slot: GcSlot,
    ) -> Result<&mut [T], GcError> {
        // SAFETY: only the caller may access this tail until the loan ends.
        Ok(unsafe { &mut *slot.numeric_tail()? })
    }
}

impl Array {
    fn data(&self) -> *mut u8 {
        self.parent.at(HEADER_SIZE)
    }

    /// Movement can also copy a vacancy. Only a reference tail has edges.
    unsafe fn moved(&self, dirty: &mut Remembered, start: usize, count: usize) {
        if self.kind == ArrayKind::Ref {
            // SAFETY: the caller completed this checked destination range.
            unsafe { dirty.store(self.parent, Some((start, count))) };
        }
    }

    #[inline]
    unsafe fn slots(&self) -> Slots {
        if self.kind != ArrayKind::Product {
            return Slots {
                data: self.data(),
                stride: self.kind.width(),
                bitmap: ptr::null_mut(),
            };
        }
        // SAFETY: the immutable prefix belongs to this live product tail.
        // Construction checked both byte ranges, including zero-width slots.
        unsafe {
            let header = self.data().cast::<u64>().read();
            let stride = (header & !BUFFER) as usize;
            let data = self.data().add(size_of::<u64>());
            let bitmap = if header & BUFFER != 0 {
                data.add(self.len * stride)
            } else {
                ptr::null_mut()
            };
            Slots {
                data,
                stride,
                bitmap,
            }
        }
    }

    unsafe fn product_slots(&self, plan: &Product, words: usize) -> Result<Slots, GcError> {
        let slots = unsafe { self.slots() };
        if self.kind != ArrayKind::Product || plan.stride() != slots.stride || plan.words() != words
        {
            return Err(GcError::InvalidSlot);
        }
        Ok(slots)
    }

    pub(in crate::heap) unsafe fn occupied(&self, index: usize) -> Result<(), GcError> {
        self.range(index, 1)?;
        if self.kind != ArrayKind::Product || !unsafe { self.slots().present(index) } {
            return Err(GcError::InvalidSlot);
        }
        Ok(())
    }

    pub(in crate::heap) unsafe fn product(
        self,
        index: usize,
        plan: &Product,
        words: &mut [u64],
    ) -> Result<(), GcError> {
        self.range(index, 1)?;
        let slots = unsafe { self.product_slots(plan, words.len()) }?;
        if !unsafe { slots.present(index) } {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: all bytes, including padding, are initialized and the
        // caller's disjoint destination spans this exact logical value.
        let bytes =
            unsafe { slice::from_raw_parts(slots.data.add(index * slots.stride), slots.stride) };
        plan.read(bytes, words);
        Ok(())
    }

    pub(in crate::heap) unsafe fn insert_product(
        self,
        start: usize,
        count: usize,
        plan: &Product,
        words: &[u64],
    ) -> Result<(), GcError> {
        self.shift_range(start, count)?;
        let slots = unsafe { self.product_slots(plan, words.len()) }?;
        // SAFETY: the entire edit and incoming span are admitted. Encoding
        // the disjoint, checked input cannot fail, collect or reenter.
        unsafe {
            if count != 0 {
                slots.move_slots(start, &slots, start + 1, count);
            }
            let bytes =
                slice::from_raw_parts_mut(slots.data.add(start * slots.stride), slots.stride);
            plan.write(bytes, words);
            slots.set(start, true);
        }
        Ok(())
    }

    // The caller owns the checked range and supplies a disjoint scalar span.
    #[inline(never)]
    pub(in crate::heap) unsafe fn fill_product(
        &self,
        start: usize,
        count: usize,
        plan: &Product,
        words: &[u64],
    ) -> Result<(), GcError> {
        let slots = unsafe { self.product_slots(plan, words.len()) }?;
        // SAFETY: the checked range fits the initialized tail. Encode once
        // and duplicate the finished bytes, including padding.
        unsafe {
            if count != 0 && slots.stride != 0 {
                let data = slots.data.add(start * slots.stride);
                plan.write(slice::from_raw_parts_mut(data, slots.stride), words);
                let mut filled = 1;
                while filled < count {
                    let n = filled.min(count - filled);
                    ptr::copy_nonoverlapping(
                        data,
                        data.add(filled * slots.stride),
                        n * slots.stride,
                    );
                    filled += n;
                }
            }
            if !slots.bitmap.is_null() {
                for index in start..start + count {
                    slots.set(index, true);
                }
            }
        }
        Ok(())
    }

    // The caller owns the live tail exclusively. The input is immutable
    // text or stack storage, disjoint from this array.
    pub(in crate::heap) unsafe fn write_bytes(
        self,
        start: usize,
        source: &[u8],
    ) -> Result<(), GcError> {
        if self.kind != ArrayKind::U8 {
            return Err(GcError::InvalidSlot);
        }
        self.range(start, source.len())?;
        unsafe { ptr::copy_nonoverlapping(source.as_ptr(), self.data().add(start), source.len()) };
        #[cfg(feature = "jit-dump")]
        jit_metrics::record(|c| c.copied_bytes += source.len());
        Ok(())
    }

    #[inline]
    fn check_value(&self, value: &ArrayValue) -> Result<(), GcError> {
        match value {
            ArrayValue::Scalar(bits) if admits(self.kind, *bits) => Ok(()),
            ArrayValue::Wide(tag, _) if self.kind == ArrayKind::Wide && *tag != u8::MAX => Ok(()),
            ArrayValue::Ref(child) if self.kind == ArrayKind::Ref && !child.is_null() => Ok(()),
            _ => Err(GcError::InvalidSlot),
        }
    }

    // The caller owns the checked range and keeps any incoming edge live.
    #[inline(never)]
    pub(in crate::heap) unsafe fn fill(
        &self,
        start: usize,
        count: usize,
        value: ArrayValue,
        dirty: &mut Remembered,
    ) -> Result<(), GcError> {
        self.check_value(&value)?;
        // SAFETY: the validated kind has a fixed width and the allocation
        // covers the entire range. No collection can observe a partial fill.
        unsafe {
            let data = self.data().add(start * self.kind.width());
            match value {
                ArrayValue::Scalar(bits) => fill_scalar(data, count, self.kind, bits),
                ArrayValue::Wide(tag, bits) => {
                    fill(data, count, WideElement::encode([u64::from(tag), bits]))
                }
                ArrayValue::Ref(edge) => {
                    fill(data, count, edge);
                    dirty.store(self.parent, Some((start, count)));
                }
            }
        }
        Ok(())
    }

    #[inline]
    pub(in crate::heap) fn range(&self, start: usize, count: usize) -> Result<(), GcError> {
        if start > self.len || count > self.len - start {
            return Err(GcError::InvalidIndex);
        }
        Ok(())
    }

    #[inline]
    pub(in crate::heap) unsafe fn scalar(self, index: usize) -> Result<u64, GcError> {
        self.range(index, 1)?;
        // SAFETY: the header's kind and checked index establish the aligned
        // scalar projection. Signed narrow values must recover their high bits.
        unsafe {
            Ok(match self.kind {
                ArrayKind::Never | ArrayKind::Ref | ArrayKind::Wide | ArrayKind::Product => {
                    return Err(GcError::InvalidSlot);
                }
                ArrayKind::Unit => 0,
                ArrayKind::Bool | ArrayKind::U8 => self.data().add(index).read() as u64,
                ArrayKind::I8 => self.data().cast::<i8>().add(index).read() as u64,
                ArrayKind::I16 => self.data().cast::<i16>().add(index).read() as u64,
                ArrayKind::U16 => self.data().cast::<u16>().add(index).read() as u64,
                ArrayKind::I32 => self.data().cast::<i32>().add(index).read() as u64,
                ArrayKind::Char | ArrayKind::U32 | ArrayKind::F32 => {
                    self.data().cast::<u32>().add(index).read() as u64
                }
                ArrayKind::I64 | ArrayKind::U64 | ArrayKind::F64 => {
                    self.data().cast::<u64>().add(index).read()
                }
            })
        }
    }

    #[inline]
    pub(in crate::heap) unsafe fn wide(self, index: usize) -> Result<[u64; 2], GcError> {
        self.range(index, 1)?;
        if self.kind != ArrayKind::Wide {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: the checked element has nine initialized bytes, even
        // when a Buffer slot is vacant or has just been retired.
        unsafe { self.data().cast::<WideElement>().add(index).read() }.decode()
    }

    fn edge(&self, index: usize) -> Result<*mut GcSlot, GcError> {
        self.range(index, 1)?;
        if self.kind != ArrayKind::Ref {
            return Err(GcError::InvalidSlot);
        }
        Ok(self.data().cast::<GcSlot>().wrapping_add(index))
    }

    pub(in crate::heap) unsafe fn reference(self, index: usize) -> Result<GcSlot, GcError> {
        // SAFETY: the checked slot is initialized even when vacant.
        let child = unsafe { self.edge(index)?.read() };
        if child.is_null() {
            Err(GcError::InvalidSlot)
        } else {
            Ok(child)
        }
    }

    // Every shift touches count + 1 slots, even a zero-distance insertion
    // or removal. Prove the inclusive end without adding unchecked inputs.
    #[inline]
    fn shift_range(&self, start: usize, count: usize) -> Result<(), GcError> {
        if start >= self.len || count >= self.len - start {
            return Err(GcError::InvalidIndex);
        }
        Ok(())
    }

    #[inline]
    pub(in crate::heap) unsafe fn insert(
        self,
        start: usize,
        count: usize,
        value: ArrayValue,
        dirty: &mut Remembered,
    ) -> Result<(), GcError> {
        self.shift_range(start, count)?;
        let valid = match &value {
            ArrayValue::Scalar(bits) => admits(self.kind, *bits),
            ArrayValue::Wide(tag, _) => self.kind == ArrayKind::Wide && *tag != u8::MAX,
            ArrayValue::Ref(child) => self.kind == ArrayKind::Ref && !child.is_null(),
        };
        if !valid {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: both ranges and the incoming carrier are established. The
        // caller keeps any child rooted. A replacement has no move to perform.
        unsafe {
            if count != 0 {
                let slots = self.slots();
                slots.move_slots(start, &slots, start + 1, count);
            }
            match value {
                ArrayValue::Scalar(bits) => write_bits(self.data(), self.kind.width(), start, bits),
                ArrayValue::Wide(tag, bits) => self
                    .data()
                    .cast::<WideElement>()
                    .add(start)
                    .write(WideElement::encode([u64::from(tag), bits])),
                ArrayValue::Ref(child) => {
                    self.data().cast::<GcSlot>().add(start).write(child);
                    dirty.store(self.parent, Some((start, count + 1)));
                }
            }
        }
        Ok(())
    }

    pub(in crate::heap) unsafe fn remove(
        self,
        start: usize,
        count: usize,
        packed_enum: bool,
        dirty: &mut Remembered,
    ) -> Result<(), GcError> {
        self.shift_range(start, count)?;
        // SAFETY: the inclusive end is in bounds. Retire the duplicate edge
        // before any other execution can observe the shifted range.
        unsafe {
            if count != 0 {
                let slots = self.slots();
                slots.move_slots(start + 1, &slots, start, count);
            }
            self.retire(start + count, 1, packed_enum);
            self.moved(dirty, start, count);
        }
        Ok(())
    }

    pub(in crate::heap) unsafe fn swap(
        self,
        left: usize,
        right: usize,
        dirty: &mut Remembered,
    ) -> Result<(), GcError> {
        self.range(left, 1)?;
        self.range(right, 1)?;
        if left != right {
            let slots = unsafe { self.slots() };
            let width = slots.stride;
            // SAFETY: distinct in-bounds physical slots do not overlap. Untyped
            // swapping retains provenance and does not interpret NULL as a value.
            unsafe {
                ptr::swap_nonoverlapping(
                    slots.data.add(left * width),
                    slots.data.add(right * width),
                    width,
                );
                if !slots.bitmap.is_null() {
                    let saved = slots.present(left);
                    slots.set(left, slots.present(right));
                    slots.set(right, saved);
                }
                self.moved(dirty, left, 1);
                self.moved(dirty, right, 1);
            }
        }
        Ok(())
    }

    pub(in crate::heap) unsafe fn copy_to(
        self,
        from: usize,
        dst: Self,
        to: usize,
        count: usize,
        dirty: &mut Remembered,
    ) -> Result<(), GcError> {
        let source = unsafe { self.slots() };
        let target = unsafe { dst.slots() };
        if self.kind != dst.kind || source.stride != target.stride {
            return Err(GcError::InvalidSlot);
        }
        self.range(from, count)?;
        dst.range(to, count)?;
        // SAFETY: both ranges and identical physical layout were checked above.
        unsafe {
            source.move_slots(from, &target, to, count);
            dst.moved(dirty, to, count);
        }
        Ok(())
    }

    pub(in crate::heap) unsafe fn release(
        self,
        start: usize,
        count: usize,
        packed_enum: bool,
    ) -> Result<(), GcError> {
        self.range(start, count)?;
        // SAFETY: the caller owns this entire checked span.
        unsafe { self.retire(start, count, packed_enum) };
        Ok(())
    }

    // The complete range is already admitted. A packed enum uses the
    // same physical kind as an integer, but only the enum has holes.
    #[inline]
    unsafe fn retire(&self, start: usize, count: usize, packed_enum: bool) {
        if self.kind == ArrayKind::Ref {
            // SAFETY: the caller owns the complete checked managed range.
            unsafe {
                fill(
                    self.data().cast::<GcSlot>().add(start).cast(),
                    count,
                    GcSlot::NULL,
                )
            };
        } else if self.kind == ArrayKind::Product {
            // SAFETY: these records have no edges and the range is in bounds.
            unsafe { self.slots().clear(start, start + count) };
        } else if packed_enum || self.kind == ArrayKind::Wide {
            let width = self.kind.width();
            // SAFETY: the checked layout fits both byte products. Zero
            // denotes a vacancy at every inline enum width.
            unsafe { self.data().add(start * width).write_bytes(0, count * width) };
        }
    }
}

#[test]
fn repeated_references_fill_only_the_requested_slots() {
    let mut heap = GcHeap::new();
    let value = heap.alloc_leaf(0, &[37]).unwrap();
    for len in 0..=65 {
        // Include both neighbors, even for an empty or partial group.
        let mut slots = [GcSlot::NULL; 67];
        let mut expected = slots;
        expected[1..1 + len].fill(value);
        // SAFETY: the entire range is private, aligned and writable.
        unsafe { repeat_page_refs(slots.as_mut_ptr().add(1), len, value) };
        assert_eq!(slots, expected, "reference count {len}");
    }
}
