//! Array headers, checked tail layout and short, actor-exclusive projections.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::{
    alloc::Layout,
    mem::{self, MaybeUninit},
    ptr, slice,
};

use crate::heap::{
    GcError, GcHeap, GcSlot,
    arrays::{ArrayInit, ArrayValue, admits},
};
use kagari_exec::heap::ArrayKind;

use super::{GC_LARGE, GcPtr, HEADER_SIZE, ObjHeader, ObjKind};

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
    pub(in crate::heap) complete: Layout,
    kind: ArrayKind,
    count: u32,
}

impl ArrayLayout {
    #[inline]
    pub(in crate::heap) fn new(kind: ArrayKind, count: u32) -> Result<Self, GcError> {
        if kind == ArrayKind::Never && count != 0 {
            return Err(GcError::InvalidSlot);
        }
        let width = kind.width();
        let bytes = width
            .checked_mul(count as usize)
            .ok_or(GcError::LayoutOverflow)?;
        let align = if kind == ArrayKind::Wide {
            assert_eq!(width, size_of::<WideElement>());
            align_of::<WideElement>()
        } else {
            width.max(1)
        };
        let tail = Layout::from_size_align(bytes, align).map_err(|_| GcError::LayoutOverflow)?;
        let (layout, offset) = Layout::new::<ObjHeader>()
            .extend(tail)
            .map_err(|_| GcError::LayoutOverflow)?;
        debug_assert_eq!(offset, HEADER_SIZE);
        Ok(Self {
            complete: layout.pad_to_align(),
            kind,
            count,
        })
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
    #[inline]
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
            match init {
                None if self.kind == ArrayKind::Ref => fill(data, len, GcSlot::NULL),
                None => data.write_bytes(0, len * self.kind.width()),
                Some(ArrayInit::Refs(values)) => {
                    ptr::copy_nonoverlapping(values.as_ptr(), data.cast(), len)
                }
                Some(ArrayInit::RepeatRef(value, _)) => fill(data, len, value),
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

/// A projection lasts only for a single non-collecting heap operation.
pub(in crate::heap) struct Array {
    data: *mut u8,
    kind: ArrayKind,
    pub(in crate::heap) len: usize,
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
            data: ptr.at(HEADER_SIZE),
            kind,
            len: header.aux as usize,
        })
    }
}

impl GcHeap {
    /// # Safety
    /// The slot must be a rooted, complete u8 array. Keep it immutable
    /// for the duration of the loan, including through any other alias.
    pub(crate) unsafe fn array_bytes(&self, slot: GcSlot) -> Result<&[u8], GcError> {
        let array = unsafe { slot.array() }?;
        if array.kind != ArrayKind::U8 {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: every byte of a fixed u8 array is initialized and
        // contiguous, and the heap loan excludes relocation.
        Ok(unsafe { slice::from_raw_parts(array.data, array.len) })
    }
}

impl Array {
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
        unsafe { ptr::copy_nonoverlapping(source.as_ptr(), self.data.add(start), source.len()) };
        #[cfg(feature = "jit-dump")]
        jit_metrics::record(|c| c.copied_bytes += source.len());
        Ok(())
    }

    pub(in crate::heap) unsafe fn fill(self, value: ArrayValue) -> Result<(), GcError> {
        // SAFETY: the caller owns the live tail. Validate its physical encoding
        // before replacing any slots. No collection can observe a partial fill.
        match value {
            ArrayValue::Scalar(bits) if admits(self.kind, bits) => {
                unsafe { fill_scalar(self.data, self.len, self.kind, bits) };
            }
            ArrayValue::Wide(tag, bits) if self.kind == ArrayKind::Wide && tag != u8::MAX => {
                unsafe {
                    fill(
                        self.data,
                        self.len,
                        WideElement::encode([u64::from(tag), bits]),
                    )
                };
            }
            ArrayValue::Ref(edge) if self.kind == ArrayKind::Ref && !edge.is_null() => {
                unsafe { fill(self.data, self.len, edge) };
            }
            _ => return Err(GcError::InvalidSlot),
        }
        Ok(())
    }

    #[inline]
    fn range(&self, start: usize, count: usize) -> Result<(), GcError> {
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
                ArrayKind::Never | ArrayKind::Ref | ArrayKind::Wide => {
                    return Err(GcError::InvalidSlot);
                }
                ArrayKind::Unit => 0,
                ArrayKind::Bool | ArrayKind::U8 => self.data.add(index).read() as u64,
                ArrayKind::I8 => self.data.cast::<i8>().add(index).read() as u64,
                ArrayKind::I16 => self.data.cast::<i16>().add(index).read() as u64,
                ArrayKind::U16 => self.data.cast::<u16>().add(index).read() as u64,
                ArrayKind::I32 => self.data.cast::<i32>().add(index).read() as u64,
                ArrayKind::Char | ArrayKind::U32 | ArrayKind::F32 => {
                    self.data.cast::<u32>().add(index).read() as u64
                }
                ArrayKind::I64 | ArrayKind::U64 | ArrayKind::F64 => {
                    self.data.cast::<u64>().add(index).read()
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
        unsafe { self.data.cast::<WideElement>().add(index).read() }.decode()
    }

    fn edge(&self, index: usize) -> Result<*mut GcSlot, GcError> {
        self.range(index, 1)?;
        if self.kind != ArrayKind::Ref {
            return Err(GcError::InvalidSlot);
        }
        Ok(self.data.cast::<GcSlot>().wrapping_add(index))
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
                self.move_slots(start, &self, start + 1, count);
            }
            match value {
                ArrayValue::Scalar(bits) => write_bits(self.data, self.kind.width(), start, bits),
                ArrayValue::Wide(tag, bits) => self
                    .data
                    .cast::<WideElement>()
                    .add(start)
                    .write(WideElement::encode([u64::from(tag), bits])),
                ArrayValue::Ref(child) => self.data.cast::<GcSlot>().add(start).write(child),
            }
        }
        Ok(())
    }

    pub(in crate::heap) unsafe fn remove(
        self,
        start: usize,
        count: usize,
        packed_enum: bool,
    ) -> Result<(), GcError> {
        self.shift_range(start, count)?;
        // SAFETY: the inclusive end is in bounds. Retire the duplicate edge
        // before any other execution can observe the shifted range.
        unsafe {
            if count != 0 {
                self.move_slots(start + 1, &self, start, count);
            }
            self.retire(start + count, 1, packed_enum);
        }
        Ok(())
    }

    pub(in crate::heap) unsafe fn swap(self, left: usize, right: usize) -> Result<(), GcError> {
        self.range(left, 1)?;
        self.range(right, 1)?;
        let width = self.kind.width();
        if left != right && width != 0 {
            // SAFETY: distinct in-bounds physical slots do not overlap. Untyped
            // swapping retains provenance and does not interpret NULL as a value.
            unsafe {
                ptr::swap_nonoverlapping(
                    self.data.add(left * width),
                    self.data.add(right * width),
                    width,
                );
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
    ) -> Result<(), GcError> {
        if self.kind != dst.kind {
            return Err(GcError::InvalidSlot);
        }
        self.range(from, count)?;
        dst.range(to, count)?;
        // SAFETY: both ranges and identical physical layout were checked above.
        unsafe { self.move_slots(from, &dst, to, count) };
        Ok(())
    }

    // Both ranges must fit, with identical kinds and exclusive tail access.
    #[inline]
    unsafe fn move_slots(&self, from: usize, dst: &Self, to: usize, count: usize) {
        let width = self.kind.width();
        #[cfg(feature = "jit-dump")]
        jit_metrics::record(|c| c.copied_bytes += count * width);
        // SAFETY: both byte ranges fit their checked layouts. `copy` is an
        // untyped memmove, preserving provenance even for overlapping GcSlots.
        unsafe {
            ptr::copy(
                self.data.add(from * width),
                dst.data.add(to * width),
                count * width,
            )
        };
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
                    self.data.cast::<GcSlot>().add(start).cast(),
                    count,
                    GcSlot::NULL,
                )
            };
        } else if packed_enum || self.kind == ArrayKind::Wide {
            let width = self.kind.width();
            // SAFETY: the checked layout fits both byte products. Zero
            // denotes a vacancy at every inline enum width.
            unsafe { self.data.add(start * width).write_bytes(0, count * width) };
        }
    }
}
