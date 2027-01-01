//! Raw allocation owners and typed projections of managed object layouts.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
#[cfg(all(feature = "jit-dump", feature = "gc-stats"))]
use std::time::Instant;
use std::{
    alloc::{Layout, alloc, dealloc},
    mem::offset_of,
    ptr::{self, NonNull},
    slice,
    sync::LazyLock,
};

use crate::{
    code::{BodyIndex, Resolved},
    heap::page::{PAGE_BYTES, PageHeader, SLOT_SIZES},
    host::HostHandle,
};
use kagari_exec::{
    heap::{
        self, ArrayKind, BARRIER, HAS_PAYLOAD, LARGE as GC_LARGE, OLD, PAYLOAD_SHIFT, REMEMBERED,
        TAG_SHIFT,
    },
    jit::{AllocationLayout, REPEAT_SLOTS, RepeatSlot},
    layout::storage::PackedEnum,
};

use self::arrays::ArrayLayout;
use super::{
    GcError, GcHeap, GcSlot, InterfaceReceiver, Placement, callables::CallableTable, page::Classes,
};

pub(super) mod arrays;
pub(crate) mod native;

type EdgeVisitor<'a> = dyn FnMut(&[GcSlot]) -> Result<(), GcError> + 'a;
type EnumTail<'a> = (u16, &'a [GcSlot], &'a [u64]);

// Ordinary enum and struct tags can have the same numeric value.
const SHARED_CLOSURE: u8 = 1 << 6;
pub(super) const GC_MARKED: u8 = 1 << 7;
const GC_IMMORTAL: u8 = heap::IMMORTAL;
// Semantic flag, independent of collector state and physical tail kind.
const TUPLE_VALUE: u8 = heap::TUPLE;
const INTERFACE_SCALAR: u16 = heap::INTERFACE_SCALAR;

/// Owns exactly one allocator block and its deallocation layout.
#[derive(Debug)]
pub(super) struct Block(NonNull<u8>, Layout);

// SAFETY: moving the unique allocation owner leaves the bytes in place.
// Heap payloads require Send, and any thread can free the allocation.
unsafe impl Send for Block {}

impl Block {
    pub(super) fn new(layout: Layout) -> Result<Self, GcError> {
        assert_ne!(layout.size(), 0);
        // SAFETY: the layout is nonzero and was checked by Layout's constructors.
        let ptr = NonNull::new(unsafe { alloc(layout) }).ok_or(GcError::AllocationFailure)?;
        Ok(Self(ptr, layout))
    }

    pub(super) fn base(&self) -> *mut u8 {
        self.0.as_ptr()
    }

    pub(super) fn size(&self) -> usize {
        self.1.size()
    }

    pub(super) fn object_ptr(&self) -> GcPtr {
        GcPtr(self.0.cast())
    }

    /// The caller must supply a page slot offset within this allocation.
    pub(super) unsafe fn slot_ptr(&self, offset: usize) -> GcPtr {
        debug_assert!(offset <= self.size() - size_of::<ObjHeader>());
        // SAFETY: caller proves the offset is within this allocation.
        GcPtr(unsafe { self.0.byte_add(offset) }.cast())
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        #[cfg(all(feature = "jit-dump", feature = "gc-stats"))]
        let start = Instant::now();
        // SAFETY: this is the original allocation pointer and its exact layout.
        unsafe { dealloc(self.base(), self.1) };
        #[cfg(all(feature = "jit-dump", feature = "gc-stats"))]
        jit_metrics::deallocated(start, self.size());
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug)]
enum ObjKind {
    Fields,
    Array,
    WithTailHeader,
    Future,
    String,
    Interface,
    HostHandle,
    Native,
    RetiredNative,
}

/// `aux` is kind-specific: tail length/count, interface witness, or Native trace flag.
#[derive(Debug)]
#[repr(C)]
struct ObjHeader {
    gc_color: u8,
    kind: ObjKind,
    layout_tag: u16,
    aux: u32,
}

impl ObjHeader {
    // Typed inputs establish the nominal enum. Only exclude representations
    // distinguishable in the header; untagged objects can share this shape.
    fn variant_tag(&self) -> Option<u16> {
        (matches!(self.kind, ObjKind::Fields | ObjKind::WithTailHeader)
            && self.gc_color & (heap::STRUCT | TUPLE_VALUE | SHARED_CLOSURE) == 0)
            .then_some(self.layout_tag)
    }

    fn ref_shape(&self) -> (usize, usize) {
        match self.kind {
            ObjKind::String | ObjKind::HostHandle | ObjKind::Native | ObjKind::RetiredNative => {
                (0, 0)
            }
            ObjKind::Array if self.layout_tag == ArrayKind::Ref as u16 => {
                (DIRECT_REFS, self.aux as usize)
            }
            ObjKind::Array => (0, 0),
            ObjKind::Fields => (DIRECT_REFS, FieldCounts(self.aux).refs()),
            ObjKind::Interface if self.layout_tag != INTERFACE_SCALAR => (DIRECT_REFS, 1),
            ObjKind::Interface => (0, 0),
            ObjKind::WithTailHeader | ObjKind::Future => (EXTENDED_REFS, self.aux as usize),
        }
    }

    #[inline(always)]
    fn first_visit(&self, callables: Option<&mut CallableTable>) -> bool {
        // Even a zero-capture closure must retain its code on first visit.
        if self.gc_color & SHARED_CLOSURE != 0
            && let Some(table) = callables
        {
            table.mark(self.layout_tag);
        }
        match self.kind {
            ObjKind::Native => self.aux != 0,
            _ => self.ref_shape().1 != 0,
        }
    }
}

/// Ordinary objects store both tail counts in the header's auxiliary word.
/// The collector only visits the reference prefix. Wider tails use full
/// counts, as do Futures whose captures may be cleared after allocation.
#[derive(Clone, Copy)]
struct FieldCounts(u32);

impl FieldCounts {
    fn pack(refs: u32, scalars: u32) -> Self {
        debug_assert!(u16::try_from(refs).is_ok() && u16::try_from(scalars).is_ok());
        Self(refs | (scalars << 16))
    }

    fn refs(self) -> usize {
        self.0 as u16 as usize
    }

    fn scalars(self) -> usize {
        (self.0 >> 16) as usize
    }

    fn scalar_offset(self) -> usize {
        (DIRECT_REFS + self.refs() * size_of::<GcSlot>()).next_multiple_of(align_of::<u64>())
    }
}

pub(crate) enum NativeTail {
    Struct,
    Variant(u16),
    Closure(BodyIndex, u16),
    RefArray,
    WideArray,
}

// The native ABI passes one opaque request. The low byte selects a page
// class. The high 24 bits hold an optional one-based native address.
const _: () = assert!(SLOT_SIZES.len() <= 1 << u8::BITS);

struct Reservation {
    class: u8,
    closure: Option<BodyIndex>,
}

impl Reservation {
    fn encode(self) -> Option<u32> {
        let body = match self.closure {
            Some(index) => index.index().checked_add(1)?,
            None => 0,
        };
        (body <= u32::MAX >> u8::BITS).then_some((body << u8::BITS) | u32::from(self.class))
    }

    fn decode_closure(request: usize) -> Option<(usize, BodyIndex)> {
        let word = u32::try_from(request).ok()?;
        let index = (word >> u8::BITS).checked_sub(1)?;
        Some((usize::from(word as u8), BodyIndex::new(index)))
    }
}

impl GcHeap {
    /// Derive the reservation request and fixed header bits from the
    /// ordinary allocator layout. Structs supply the epoch at entry.
    /// Only the native 64-bit little-endian
    /// contract can write the two dense tails as consecutive words.
    pub(crate) fn native_layout(
        tail: NativeTail,
        [refs, scalars]: [usize; 2],
    ) -> Option<AllocationLayout> {
        let fields = |shape: ObjectLayout, tag| {
            matches!(shape.kind, ObjKind::Fields)
                .then(|| (shape.complete, shape.header(tag, false)))
        };
        let mut closure = None;
        let (layout, header) = match tail {
            NativeTail::Struct => fields(ObjectLayout::structure(refs, scalars).ok()?, 0)?,
            NativeTail::Variant(tag) => fields(ObjectLayout::new(refs, scalars).ok()?, tag)?,
            NativeTail::Closure(target, tag) => {
                closure = Some(target);
                fields(ObjectLayout::closure(tag, refs, scalars).ok()?, tag)?
            }
            NativeTail::WideArray => {
                if refs != 0 || !scalars.is_multiple_of(2) {
                    return None;
                }
                let len = (scalars / 2).try_into().ok()?;
                let shape = ArrayLayout::new(ArrayKind::Wide, len).ok()?;
                (shape.allocation().ok()?, shape.header(false))
            }
            NativeTail::RefArray => {
                let len = refs.try_into().ok()?;
                let shape = ArrayLayout::new(ArrayKind::Ref, len).ok()?;
                (shape.allocation().ok()?, shape.header(false))
            }
        };
        if !matches!(tail, NativeTail::WideArray)
            && layout.size() != HEADER_SIZE + (refs + scalars) * 8
        {
            return None;
        }
        let bits = u64::from(header.gc_color)
            | (u64::from(header.kind as u8) << 8)
            | (u64::from(header.layout_tag) << 16)
            | (u64::from(header.aux) << 32);
        let class = Classes::class_for(layout)?;
        let request = Reservation {
            class: class.try_into().ok()?,
            closure,
        };
        Some(AllocationLayout {
            request: request.encode()?,
            header: bits,
            bitmap: match tail {
                NativeTail::Closure(_, 0) => None,
                _ => Self::bitmap(class),
            },
        })
    }

    /// Derive immutable rows once from the same native layout as literals.
    /// The table contains no actor addresses. Reload the heap at each claim.
    pub(crate) fn repeat_slots() -> *const RepeatSlot {
        static ROWS: LazyLock<Option<[RepeatSlot; REPEAT_SLOTS]>> = LazyLock::new(|| {
            let mut rows = [RepeatSlot::default(); REPEAT_SLOTS];
            for (len, row) in rows.iter_mut().enumerate() {
                let layout = GcHeap::native_layout(NativeTail::RefArray, [len, 0])?;
                let bitmap = layout.bitmap?;
                *row = RepeatSlot {
                    header: layout.header,
                    stride: bitmap.stride,
                    live: bitmap.live,
                    base: bitmap.base,
                    free: bitmap.free,
                    counter: bitmap.counter.unwrap_or(0),
                };
            }
            Some(rows)
        });
        ROWS.as_ref().map_or(ptr::null(), |rows| rows.as_ptr())
    }

    /// A miss consumes neither weak metadata nor page storage.
    ///
    /// # Safety
    /// The caller supplies the exact request and address directory from
    /// the same active publication. Fill the verified header and both tails
    /// and root the object before any transfer or collection.
    #[inline]
    pub(crate) unsafe fn reserve_native<'a>(
        &mut self,
        request: usize,
        ceiling: usize,
        image: u64,
        resolve: impl FnOnce(BodyIndex) -> Option<Resolved<'a>>,
    ) -> Option<*mut u8> {
        let slot = if request < SLOT_SIZES.len() {
            self.reserve_existing(request, ceiling)
        } else {
            self.reserve_closure(request, ceiling, image, resolve)
        };
        slot.map(GcPtr::uninitialized)
    }

    // Keep weak registration and its lease out of ordinary allocations.
    #[inline(never)]
    fn reserve_closure<'a>(
        &mut self,
        request: usize,
        ceiling: usize,
        image: u64,
        resolve: impl FnOnce(BodyIndex) -> Option<Resolved<'a>>,
    ) -> Option<GcPtr> {
        let (class, address) = Reservation::decode_closure(request)?;
        let owner = resolve(address)?;
        let tag = owner.body.function().closure_tag();
        if let Some(selected) = self.callables.selection(tag) {
            return if selected == image {
                self.reserve_existing(class, ceiling)
            } else {
                None
            };
        }
        if owner.descriptors.image_id() != image || !self.callables.has_space(tag) {
            return None;
        }
        let ptr = self.reserve_existing(class, ceiling)?;
        // Give the weak key a valid empty Fields header even if the
        // registration panics. The generated caller fills its real layout.
        let empty = ObjHeader {
            gc_color: 0,
            kind: ObjKind::Fields,
            layout_tag: 0,
            aux: 0,
        };
        // SAFETY: the reserved slot is exclusive and fits a header.
        unsafe { ptr.0.as_ptr().write(empty) };
        self.callables
            .insert_new(GcSlot::from_ptr(ptr), tag, owner.capture());
        Some(ptr)
    }

    /// Read the supplying epoch tag of a live struct, including wide tails.
    ///
    /// # Safety
    /// The caller keeps the object live for this read.
    pub(crate) unsafe fn struct_tag(&self, slot: GcSlot) -> Option<u16> {
        let ptr = slot.ptr()?;
        // SAFETY: the rooted object has a readable header.
        let header = unsafe { &*ptr.0.as_ptr() };
        (header.gc_color & heap::STRUCT != 0).then_some(header.layout_tag)
    }

    /// Borrow a typed enum's tag and tails, using caller storage for immediates.
    /// A mismatched header returns `None`; null remains an invalid slot.
    ///
    /// # Safety
    /// The supplying owner must keep the slot live throughout the loan.
    #[inline]
    pub(crate) unsafe fn enum_tail<'a>(
        &'a self,
        slot: GcSlot,
        inline: &'a mut Option<u64>,
    ) -> Result<Option<EnumTail<'a>>, GcError> {
        if let Some((tag, payload)) = slot.inline_parts() {
            *inline = payload;
            return Ok(Some((tag, &[], inline.as_slice())));
        }
        // SAFETY: the caller keeps the boxed input live.
        unsafe { self.boxed_enum_tail(slot) }
    }

    /// Borrow a compact or wide variant. Null and immediates have no object storage.
    ///
    /// # Safety
    /// The supplying owner must keep the object live throughout the loan.
    #[inline]
    pub(crate) unsafe fn boxed_enum_tail(
        &self,
        slot: GcSlot,
    ) -> Result<Option<EnumTail<'_>>, GcError> {
        let ptr = slot.ptr().ok_or(GcError::InvalidSlot)?;
        // SAFETY: the initialized header and both tails stay readable under
        // the heap borrow, which excludes mutation and collection.
        unsafe {
            let header = &*ptr.0.as_ptr();
            Ok(header
                .variant_tag()
                .map(|tag| (tag, ptr.refs(), ptr.scalars())))
        }
    }

    /// Write one compact struct scalar, leaving misses for effect dispatch.
    ///
    /// # Safety
    /// The receiver must be live in this heap or leased. The caller verifies
    /// field mutability and representation for an in-range struct write.
    #[inline]
    pub(crate) unsafe fn try_set_struct_scalar(
        &mut self,
        parent: GcSlot,
        index: usize,
        bits: u64,
    ) -> bool {
        let Some(ptr) = parent.ptr() else {
            return false;
        };
        // SAFETY: the rooted receiver has an initialized header.
        let header = unsafe { &*ptr.0.as_ptr() };
        if !matches!(header.kind, ObjKind::Fields)
            || header.gc_color & (heap::STRUCT | TUPLE_VALUE | GC_IMMORTAL) != heap::STRUCT
        {
            return false;
        }
        let counts = FieldCounts(header.aux);
        if index >= counts.scalars() {
            return false;
        }
        // SAFETY: the checked word lies in the exclusive, aligned scalar tail.
        unsafe { ptr.at::<u64>(counts.scalar_offset()).add(index).write(bits) };
        true
    }

    /// Commit only when the parent needs no post-store recording.
    /// Every miss leaves the original edge intact for effect dispatch.
    ///
    /// # Safety
    /// Both slots must be live in this heap or leased. For a mutable struct
    /// the caller must establish the field type and permit retaining the child.
    #[inline]
    pub(crate) unsafe fn try_set_struct_ref(
        &mut self,
        parent: GcSlot,
        index: usize,
        child: GcSlot,
    ) -> bool {
        let Some(ptr) = parent.ptr() else {
            return false;
        };
        // SAFETY: the rooted receiver has an initialized header.
        let header = unsafe { &*ptr.0.as_ptr() };
        if !matches!(header.kind, ObjKind::Fields)
            || header.gc_color & (heap::STRUCT | TUPLE_VALUE | GC_IMMORTAL | BARRIER)
                != heap::STRUCT
            || index >= FieldCounts(header.aux).refs()
        {
            return false;
        }
        // SAFETY: the exclusive heap loan covers the checked compact tail.
        unsafe { ptr.at::<GcSlot>(DIRECT_REFS).add(index).write(child) };
        true
    }

    /// Borrow a compact struct or the requested boxed variant. A wider
    /// allocation or failed tag check takes the general effect path.
    ///
    /// # Safety
    /// The caller must keep the object live in this heap or lease its
    /// immutable storage throughout the loan.
    #[inline]
    pub(crate) unsafe fn fields(
        &self,
        parent: GcSlot,
        variant: Option<u16>,
    ) -> Option<(&[GcSlot], &[u64])> {
        let ptr = parent.ptr()?;
        // SAFETY: the rooted object has a readable header.
        let header = unsafe { &*ptr.0.as_ptr() };
        let valid = match variant {
            Some(tag) => header.variant_tag() == Some(tag),
            None => header.gc_color & (heap::STRUCT | TUPLE_VALUE) == heap::STRUCT,
        };
        if !matches!(header.kind, ObjKind::Fields) || !valid {
            return None;
        }
        let counts = FieldCounts(header.aux);
        // SAFETY: ObjectLayout::with_tails extended this header with the
        // reference and scalar arrays in order, including alignment for
        // empty arrays. The shared loan excludes collection and mutation.
        unsafe {
            Some((
                slice::from_raw_parts(ptr.at(DIRECT_REFS), counts.refs()),
                slice::from_raw_parts(ptr.at(counts.scalar_offset()), counts.scalars()),
            ))
        }
    }
}

/// Second length for wide objects and Futures.
#[repr(C)]
struct TailHeader {
    scalar_count: u32,
}

// Store the initialized capability as a Rust value, not a numeric bank or a
// byte encoding of its fields. The payload has no destructor or GC edges.
#[repr(C)]
struct HostProxy {
    header: ObjHeader,
    handle: HostHandle,
}

pub(super) const HOST_PROXY_LAYOUT: Layout = Layout::new::<HostProxy>();

const HEADER_SIZE: usize = size_of::<ObjHeader>();
const DIRECT_REFS: usize = HEADER_SIZE.next_multiple_of(align_of::<GcSlot>());
const DIRECT_SCALARS: usize = HEADER_SIZE.next_multiple_of(align_of::<u64>());
const TAIL_HEADER: usize = HEADER_SIZE.next_multiple_of(align_of::<TailHeader>());
const EXTENDED_REFS: usize =
    (TAIL_HEADER + size_of::<TailHeader>()).next_multiple_of(align_of::<GcSlot>());
const _: () = {
    assert!(HEADER_SIZE == 8);
    assert!(align_of::<ObjHeader>() == 4);
};

/// Only storage can mint a slot word. Object pointers keep their original
/// provenance; an odd word is data and must never become a `GcPtr`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub(super) struct SlotWord {
    raw: *mut ObjHeader,
}

// SAFETY: object slots have the same transfer contract as GcPtr. Null and
// immediate values carry no access to an allocation.
unsafe impl Send for SlotWord {}

const _: () = assert!(align_of::<ObjHeader>() >= 2);
const INLINE: usize = heap::INLINE;
const _: () = {
    assert!(
        GC_MARKED
            | BARRIER
            | GC_LARGE
            | GC_IMMORTAL
            | TUPLE_VALUE
            | heap::STRUCT
            | SHARED_CLOSURE
            | REMEMBERED
            == u8::MAX
    );
    assert!(HEADER_SIZE == heap::HEADER as usize);
    if cfg!(target_pointer_width = "64") {
        assert!(DIRECT_REFS == HEADER_SIZE && DIRECT_SCALARS == HEADER_SIZE);
        assert!(size_of::<GcSlot>() == 8 && align_of::<u64>() == 8);
    }
    assert!(size_of::<GcSlot>() == size_of::<usize>());
    assert!(offset_of!(ObjHeader, gc_color) == heap::FLAGS);
    assert!(offset_of!(ObjHeader, kind) == heap::KIND);
    assert!(offset_of!(ObjHeader, layout_tag) == heap::TAG);
    assert!(offset_of!(ObjHeader, aux) == heap::AUX);
    assert!(ObjKind::Fields as u8 == heap::FIELDS);
    assert!(ObjKind::Array as u8 == heap::ARRAY);
    assert!(ObjKind::String as u8 == heap::STRING);
    assert!(ObjKind::Interface as u8 == heap::INTERFACE);
};
/// Layout operands for the non-collecting ARM64 projection. Only ordinary
/// packed fields and array tails are addressable by that code.
#[cfg(all(target_os = "macos", target_arch = "aarch64", not(miri)))]
pub(crate) mod arm64 {
    use super::{
        DIRECT_REFS, GC_IMMORTAL, GcSlot, HEADER_SIZE, INLINE, ObjHeader, ObjKind, TUPLE_VALUE,
        offset_of,
    };

    pub(crate) const ARRAY: u8 = ObjKind::Array as u8;
    pub(crate) const FIELDS: u8 = ObjKind::Fields as u8;
    pub(crate) const READONLY: u8 = GC_IMMORTAL | TUPLE_VALUE;
    pub(crate) const TAG_SHIFT: u32 = super::TAG_SHIFT;

    const _: () = {
        assert!(HEADER_SIZE == 8 && DIRECT_REFS == 8);
        assert!(size_of::<GcSlot>() == 8 && INLINE == 1);
        assert!(offset_of!(ObjHeader, gc_color) == 0);
        assert!(offset_of!(ObjHeader, kind) == 1);
        assert!(offset_of!(ObjHeader, layout_tag) == 2);
        assert!(offset_of!(ObjHeader, aux) == 4);
    };
}

impl GcSlot {
    pub(crate) const NULL: Self = Self(SlotWord {
        raw: ptr::null_mut(),
    });

    pub(crate) fn is_null(self) -> bool {
        self.0.raw.is_null()
    }

    pub(super) fn from_ptr(ptr: GcPtr) -> Self {
        let raw = ptr.0.as_ptr();
        debug_assert!(raw.is_aligned());
        Self(SlotWord { raw })
    }

    pub(super) fn ptr(self) -> Option<GcPtr> {
        if self.is_inline() {
            return None;
        }
        NonNull::new(self.0.raw).map(GcPtr)
    }

    /// Pack an immutable, reference-free enum on 64-bit targets. A present
    /// scalar must be in `i32::MIN..=u32::MAX` when interpreted as signed bits.
    pub(crate) fn inline_enum(tag: u16, payload: Option<u64>) -> Option<Self> {
        if !cfg!(target_pointer_width = "64") {
            return None;
        }
        let mut word = INLINE | (usize::from(tag) << TAG_SHIFT);
        if let Some(bits) = payload {
            if !(i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&(bits as i64)) {
                return None;
            }
            word |= HAS_PAYLOAD | ((bits << PAYLOAD_SHIFT) as usize);
        }
        Some(Self(SlotWord {
            raw: ptr::without_provenance_mut(word),
        }))
    }

    /// An immediate root embedded in generated code, never dereferenced.
    pub(crate) fn inline_word(tag: u16, bits: Option<u64>) -> Option<usize> {
        Some(Self::inline_enum(tag, bits)?.0.raw.addr())
    }

    pub(crate) fn is_inline(self) -> bool {
        cfg!(target_pointer_width = "64") && self.0.raw.addr() & INLINE != 0
    }

    /// Zero and invalid payloads cannot become initialized roots.
    #[inline(always)]
    pub(crate) fn from_packed(layout: PackedEnum, bits: u64) -> Option<Self> {
        let (tag, payload) = layout.decode(bits)?;
        Self::inline_enum(tag, payload)
    }

    #[inline(always)]
    pub(crate) fn to_packed(self, layout: PackedEnum) -> Option<u64> {
        let (tag, payload) = self.inline_parts()?;
        layout.encode(tag, payload)
    }

    /// Compose a verified nested variant while preserving its logical root input.
    #[inline]
    pub(crate) fn nested_enum(tag: u16, child: PackedEnum, value: Self) -> Option<Self> {
        let (inner, payload) = value.inline_parts()?;
        Self::inline_enum(tag, Some(child.rank(inner, payload)?))
    }

    /// Check the active outer case before interpreting its dense child ordinal.
    #[inline]
    pub(crate) fn nested_payload(self, tag: u16, child: PackedEnum) -> Option<Self> {
        let (actual, bits) = self.inline_parts()?;
        if actual != tag {
            return None;
        }
        let (inner, payload) = child.unrank(bits?)?;
        Self::inline_enum(inner, payload)
    }

    pub(super) fn inline_parts(self) -> Option<(u16, Option<u64>)> {
        if !self.is_inline() {
            return None;
        }
        let word = self.0.raw.addr();
        let tag = (word >> TAG_SHIFT) as u16;
        let payload = (word & HAS_PAYLOAD != 0).then_some(((word as i64) >> PAYLOAD_SHIFT) as u64);
        Some((tag, payload))
    }
}

/// Address of an object header with the backing allocation's provenance. A
/// copied address alone does not establish either ownership or current liveness.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub(super) struct GcPtr(NonNull<ObjHeader>);

// SAFETY: a pointer carries neither a borrow nor shared access to mutable
// storage. Dereference requires a live allocation from the exclusive actor
// heap (whose Native payloads are Send) or a leased immutable literal.
unsafe impl Send for GcPtr {}

impl GcPtr {
    /// The offset from this word's first slot must select a complete
    /// slot in the same attached page with the owning class's stride.
    pub(super) unsafe fn word_slot(self, offset: usize) -> Self {
        debug_assert!(self.page().1 + offset <= PAGE_BYTES - size_of::<ObjHeader>());
        // SAFETY: the caller selected a valid bit within this allocation.
        Self(unsafe { self.0.byte_add(offset) })
    }

    /// Initialize the complete matching layout in exclusive, uninitialized storage.
    pub(super) unsafe fn initialize(
        self,
        layout: ObjectLayout,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
        large: bool,
    ) {
        debug_assert_eq!(layout.scalar_count as usize, scalars.len());
        // SAFETY: the caller supplies a disjoint source and a matching layout.
        unsafe {
            let dst = self.initialize_prefix(layout, tag, refs, large);
            if !scalars.is_empty() {
                ptr::copy_nonoverlapping(scalars.as_ptr(), dst, scalars.len());
            }
        }
    }

    /// Initialize the header and traced tail of an exclusive reservation.
    /// The caller initializes every scalar word before publishing the object.
    pub(super) unsafe fn initialize_prefix(
        self,
        layout: ObjectLayout,
        tag: u16,
        refs: &[GcSlot],
        large: bool,
    ) -> *mut u64 {
        debug_assert_eq!(layout.ref_count as usize, refs.len());
        // SAFETY: the caller owns a block sufficient for this exact layout.
        // Offsets come from Layout, and the initializer slices don't alias it.
        unsafe {
            self.0.as_ptr().write(layout.header(tag, large));
            if matches!(layout.kind, ObjKind::WithTailHeader | ObjKind::Future) {
                self.at::<TailHeader>(TAIL_HEADER).write(TailHeader {
                    scalar_count: layout.scalar_count,
                });
            }
            if !refs.is_empty() {
                ptr::copy_nonoverlapping(refs.as_ptr(), self.at(layout.refs_offset), refs.len());
            }
            self.at(layout.scalars_offset)
        }
    }

    /// Initialize exclusive, uninitialized storage of `HOST_PROXY_LAYOUT`.
    pub(super) unsafe fn initialize_host_handle(self, handle: HostHandle, large: bool) {
        // SAFETY: the caller reserved matching, aligned storage. The #[repr(C)]
        // prefix is the same header used for all heap allocations.
        unsafe {
            self.0.cast::<HostProxy>().as_ptr().write(HostProxy {
                header: ObjHeader {
                    gc_color: if large { GC_LARGE } else { 0 },
                    kind: ObjKind::HostHandle,
                    layout_tag: 0,
                    aux: 0,
                },
                handle,
            });
        }
    }

    pub(super) unsafe fn host_handle(self) -> Option<HostHandle> {
        // SAFETY: the caller keeps the initialized header readable.
        if !matches!(unsafe { (*self.0.as_ptr()).kind }, ObjKind::HostHandle) {
            return None;
        }
        // SAFETY: only the typed initializer sets this kind. This copies the
        // initialized capability and does not depend on its internal layout.
        Some(unsafe { (*self.0.cast::<HostProxy>().as_ptr()).handle })
    }

    /// Mark a live object and report whether its edges need scanning. Only
    /// shared immutable leaves may be visited without exclusive heap access.
    // Keep the discovery check inside the edge walk.
    #[inline(always)]
    pub(super) unsafe fn mark(self, callables: Option<&mut CallableTable>) -> bool {
        // SAFETY: the caller already handled shared immutable leaves.
        let flags = unsafe { self.flags() };
        debug_assert_eq!(flags & GC_IMMORTAL, 0);
        if flags & GC_LARGE != 0 {
            if flags & GC_MARKED != 0 {
                return false;
            }
            // SAFETY: individually owned objects keep the mark in their header.
            unsafe { (*self.0.as_ptr()).gc_color = flags | GC_MARKED };
        } else {
            let (page, offset) = self.page();
            // SAFETY: provenance is from the owning page. Its header is disjoint
            // from all object bytes, and collection has exclusive access.
            if !unsafe { (&mut *page).mark(offset) } {
                return false;
            }
        }
        unsafe { &*self.0.as_ptr() }.first_visit(callables)
    }

    /// Query an initialized object while the owning heap is paused before sweep.
    pub(super) unsafe fn is_marked(self) -> bool {
        // SAFETY: caller keeps the initialized object live and shared.
        let color = unsafe { (*self.0.as_ptr()).gc_color };
        if color & (GC_IMMORTAL | GC_LARGE) != 0 {
            return color & (GC_IMMORTAL | GC_MARKED) != 0;
        }
        let (page, offset) = self.page();
        // SAFETY: flags distinguish a page-backed slot and its page is still live.
        unsafe { (&*page).is_marked(offset) }
    }

    /// The operand must be the base of a live managed parent, never an immediate.
    pub(super) unsafe fn from_parent(ptr: *mut u8) -> Self {
        unsafe { Self(NonNull::new_unchecked(ptr.cast())) }
    }

    /// Read the flag byte of a live initialized object.
    #[inline]
    pub(super) unsafe fn flags(self) -> u8 {
        unsafe { (*self.0.as_ptr()).gc_color }
    }

    #[inline]
    pub(super) unsafe fn is_old(self) -> bool {
        unsafe { self.flags() & OLD != 0 }
    }

    /// Only a stopped commit may publish this initialized page survivor.
    #[inline]
    pub(super) unsafe fn promote(self) {
        unsafe { (*self.0.as_ptr()).gc_color |= BARRIER };
    }

    /// An ordinary parent needs no further recording until commit.
    pub(super) unsafe fn remember(self, carded: bool) {
        // SAFETY: a live old parent owns its layout throughout registration.
        unsafe {
            let flags = &mut (*self.0.as_ptr()).gc_color;
            *flags |= REMEMBERED;
            if !carded {
                *flags &= !BARRIER;
            }
        }
    }

    /// Consume one registered parent while its storage is still pinned.
    pub(super) unsafe fn forget(self) {
        let flags = unsafe { &mut (*self.0.as_ptr()).gc_color };
        *flags = (*flags & !REMEMBERED) | BARRIER;
    }

    /// Return the card bytes cleared on a survivor, or None for dead storage.
    pub(super) unsafe fn sweep_individual(self, reset_cards: bool, marking: bool) -> Option<usize> {
        // SAFETY: caller keeps the initialized individual block live and exclusive.
        let color = unsafe { &mut (*self.0.as_ptr()).gc_color };
        debug_assert_eq!(*color & (GC_IMMORTAL | GC_LARGE), GC_LARGE);
        if *color & GC_MARKED == 0 {
            return None;
        }
        if marking {
            // Only young blocks participate in an interleaved Minor.
            debug_assert_eq!(*color & heap::OLD, 0);
            *color |= BARRIER;
            return Some(0);
        }
        let remembered = *color & REMEMBERED != 0;
        *color = (*color & !(GC_MARKED | REMEMBERED)) | BARRIER;
        // SAFETY: a failed append can leave unlogged card writes.
        // Only survivors need a clean card table on resumption.
        Some(if remembered || reset_cards {
            unsafe { self.clear_cards() }
        } else {
            0
        })
    }

    pub(super) unsafe fn clear_individual_mark(self) {
        // SAFETY: caller keeps the initialized individual block live and exclusive.
        unsafe { (*self.0.as_ptr()).gc_color &= !GC_MARKED };
    }

    /// Seal a fresh one-field allocation without changing its tail layout.
    pub(super) unsafe fn seal_interface(self, application: u32) {
        // SAFETY: caller owns the freshly allocated, unpublished object.
        let header = unsafe { &mut *self.0.as_ptr() };
        debug_assert!(matches!(header.kind, ObjKind::Fields));
        let counts = FieldCounts(header.aux);
        debug_assert_eq!(counts.refs() + counts.scalars(), 1);
        if counts.scalars() == 1 {
            header.layout_tag = INTERFACE_SCALAR;
        }
        header.kind = ObjKind::Interface;
        header.aux = application;
    }

    pub(super) unsafe fn interface(self) -> Option<(u32, InterfaceReceiver)> {
        // SAFETY: caller keeps the initialized object live and readable.
        let header = unsafe { &*self.0.as_ptr() };
        if !matches!(header.kind, ObjKind::Interface) {
            return None;
        }
        // SAFETY: sealing records the exact original one-field tail. GC uses
        // the same immutable tag and never visits a scalar tail as an edge.
        let receiver = unsafe {
            if header.layout_tag == INTERFACE_SCALAR {
                InterfaceReceiver::Scalar(self.at::<u64>(DIRECT_SCALARS).read())
            } else {
                InterfaceReceiver::Ref(self.at::<GcSlot>(DIRECT_REFS).read())
            }
        };
        Some((header.aux, receiver))
    }

    pub(super) unsafe fn is_future(self) -> bool {
        // SAFETY: the caller keeps the initialized header readable.
        matches!(unsafe { (*self.0.as_ptr()).kind }, ObjKind::Future)
    }

    /// Truncate both typed tails. The allocation retains its original size.
    pub(super) unsafe fn clear_future_captures(self) {
        // SAFETY: the caller has exclusive access to a live Future, whose
        // layout always has a TailHeader even when one or both banks are empty.
        unsafe {
            debug_assert!(self.is_future());
            (*self.0.as_ptr()).aux = 0;
            (*self.at::<TailHeader>(TAIL_HEADER)).scalar_count = 0;
        }
    }

    pub(super) unsafe fn is_tuple(self) -> bool {
        // SAFETY: the caller keeps the initialized header readable.
        unsafe { (*self.0.as_ptr()).gc_color & TUPLE_VALUE != 0 }
    }

    pub(super) unsafe fn shared_tag(self) -> u16 {
        // SAFETY: the caller keeps this initialized object readable.
        let header = unsafe { &*self.0.as_ptr() };
        if header.gc_color & SHARED_CLOSURE != 0 {
            header.layout_tag
        } else {
            0
        }
    }

    pub(super) unsafe fn tag(self) -> u16 {
        // SAFETY: caller keeps the initialized object readable.
        unsafe { (*self.0.as_ptr()).layout_tag }
    }

    pub(super) unsafe fn refs<'a>(self) -> &'a [GcSlot] {
        // SAFETY: the caller ties the result lifetime to shared access to the
        // initialized object, excluding shape changes and tail writes.
        let (offset, count) = unsafe { self.ref_shape() };
        if count == 0 {
            return &[];
        }
        // SAFETY: the object was initialized with this exact typed tail.
        unsafe { slice::from_raw_parts(self.at(offset), count) }
    }

    // Decode the physical reference bank separately from first_visit,
    // ref_shape and the production edge scanner. Native layout belongs to
    // its provider, whose immutable projection is the only way to read it.
    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) unsafe fn physical_edges(self) -> Result<Vec<GcSlot>, GcError> {
        // SAFETY: the oracle verified occupancy before lending this object.
        let header = unsafe { self.0.as_ref() };
        let (offset, count) = match header.kind {
            ObjKind::Native => {
                let mut slots = Vec::new();
                unsafe {
                    self.visit_native_edges(&mut |run| {
                        slots.extend_from_slice(run);
                        Ok(())
                    })?
                };
                return Ok(slots);
            }
            ObjKind::Fields => (DIRECT_REFS, header.aux as u16 as usize),
            ObjKind::WithTailHeader | ObjKind::Future => (EXTENDED_REFS, header.aux as usize),
            ObjKind::Array if header.layout_tag == ArrayKind::Ref as u16 => {
                (DIRECT_REFS, header.aux as usize)
            }
            ObjKind::Interface if header.layout_tag != INTERFACE_SCALAR => (DIRECT_REFS, 1),
            ObjKind::RetiredNative => panic!("reachable detached payload"),
            ObjKind::Interface | ObjKind::Array | ObjKind::String | ObjKind::HostHandle => {
                return Ok(Vec::new());
            }
        };
        // SAFETY: these are initialized reference slots of the corresponding layout.
        Ok(unsafe { slice::from_raw_parts(self.at::<GcSlot>(offset), count) }.to_vec())
    }

    // The caller keeps the object live and its edges stable. Hosts
    // and dirty cardless owners consume the whole physical projection.
    #[inline(always)]
    pub(super) unsafe fn visit_edges(
        self,
        visit: &mut impl FnMut(&[GcSlot]) -> Result<(), GcError>,
    ) -> Result<(), GcError> {
        unsafe { self.visit_slice(0, usize::MAX, visit) }.map(|_| ())
    }

    // The next index is meaningful only for this nonmoving owner.
    // Never retain a header borrow across the visitor, which may mark
    // this very object through a self edge.
    #[inline(always)]
    pub(super) unsafe fn visit_slice(
        self,
        start: usize,
        limit: usize,
        visit: &mut impl FnMut(&[GcSlot]) -> Result<(), GcError>,
    ) -> Result<Option<usize>, GcError> {
        // SAFETY: a Native trace is indivisible. It can report many spans.
        if matches!(unsafe { (*self.0.as_ptr()).kind }, ObjKind::Native) {
            unsafe { self.visit_native_edges(visit)? };
            return Ok(None);
        }
        // SAFETY: only the reference tail is borrowed. Claiming a Future
        // may have cleared its entire bank since the preceding step.
        let edges = unsafe { self.refs() };
        if start >= edges.len() {
            return Ok(None);
        }
        let end = start.saturating_add(limit).min(edges.len());
        visit(&edges[start..end])?;
        Ok((end < edges.len()).then_some(end))
    }

    pub(super) unsafe fn scalars<'a>(self) -> &'a [u64] {
        // SAFETY: the caller ties the result lifetime to shared access to the
        // initialized object, excluding shape changes and tail writes.
        let (offset, count) = unsafe { self.scalar_shape() };
        if count == 0 {
            return &[];
        }
        // SAFETY: the aligned offset and count reproduce the checked Layout.
        unsafe { slice::from_raw_parts(self.at(offset), count) }
    }

    #[inline]
    pub(super) unsafe fn set_scalars(self, index: usize, words: &[u64]) -> Result<(), GcError> {
        // SAFETY: the initialized header is live, including for shared literals.
        let header = unsafe { &*self.0.as_ptr() };
        if header.gc_color & (GC_IMMORTAL | TUPLE_VALUE) != 0
            || !matches!(header.kind, ObjKind::Fields | ObjKind::WithTailHeader)
        {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: for remaining objects the caller owns the live scalar tail.
        let (offset, count) = unsafe { self.scalar_shape() };
        // An empty product at the end of a mutable owner is a valid span.
        if index > count || words.len() > count - index {
            return Err(GcError::InvalidIndex);
        }
        // SAFETY: the complete range lies inside the aligned scalar tail.
        // The input comes from separate storage owned by the caller.
        unsafe {
            self.at::<u64>(offset)
                .add(index)
                .copy_from_nonoverlapping(words.as_ptr(), words.len())
        };
        Ok(())
    }

    unsafe fn scalar_shape(self) -> (usize, usize) {
        // SAFETY: caller keeps the initialized object readable.
        let header = unsafe { &*self.0.as_ptr() };
        match header.kind {
            ObjKind::Fields => {
                let counts = FieldCounts(header.aux);
                (counts.scalar_offset(), counts.scalars())
            }
            ObjKind::Array
            | ObjKind::String
            | ObjKind::Interface
            | ObjKind::HostHandle
            | ObjKind::Native
            | ObjKind::RetiredNative => (0, 0),
            ObjKind::WithTailHeader | ObjKind::Future => {
                // SAFETY: this object kind has an initialized tail shape header.
                let tail = unsafe { &*self.at::<TailHeader>(TAIL_HEADER) };
                let refs_end = EXTENDED_REFS + header.aux as usize * size_of::<GcSlot>();
                (
                    refs_end.next_multiple_of(align_of::<u64>()),
                    tail.scalar_count as usize,
                )
            }
        }
    }

    pub(super) unsafe fn set_ref(self, index: usize, child: GcSlot) -> Result<(), GcError> {
        // SAFETY: caller owns a live, exclusively accessible object.
        let header = unsafe { &*self.0.as_ptr() };
        if header.gc_color & (GC_IMMORTAL | TUPLE_VALUE) != 0
            || matches!(
                header.kind,
                ObjKind::Array
                    | ObjKind::Interface
                    | ObjKind::Future
                    | ObjKind::HostHandle
                    | ObjKind::Native
                    | ObjKind::RetiredNative
            )
        {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: same exclusive access, now to a mutable ref tail.
        let (offset, count) = unsafe { self.ref_shape() };
        if index >= count {
            return Err(GcError::InvalidIndex);
        }
        // SAFETY: index was checked against the exact initialized ref tail.
        unsafe { self.at::<GcSlot>(offset).add(index).write(child) };
        Ok(())
    }

    unsafe fn ref_shape(self) -> (usize, usize) {
        // SAFETY: caller keeps the initialized object readable.
        unsafe { &*self.0.as_ptr() }.ref_shape()
    }

    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) unsafe fn string_len(self) -> Option<u32> {
        // SAFETY: the stopped inventory owns the initialized header.
        let header = unsafe { &*self.0.as_ptr() };
        matches!(header.kind, ObjKind::String).then_some(header.aux)
    }

    pub(super) unsafe fn string<'a>(self) -> Result<&'a str, GcError> {
        // SAFETY: caller has a live header and keeps the object readable for 'a.
        let header = unsafe { &*self.0.as_ptr() };
        if !matches!(header.kind, ObjKind::String) {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: a completed builder or immutable ShortLiteral supplies
        // exactly `aux` initialized UTF-8 bytes, which are never changed.
        Ok(unsafe {
            let bytes = slice::from_raw_parts(self.at(HEADER_SIZE), header.aux as usize);
            str::from_utf8_unchecked(bytes)
        })
    }

    pub(super) fn uninitialized(self) -> *mut u8 {
        self.0.as_ptr().cast()
    }

    pub(super) fn page(self) -> (*mut PageHeader, usize) {
        let ptr = self.0.as_ptr();
        let base = ptr.map_addr(|addr| addr & !(PAGE_BYTES - 1));
        (base.cast(), ptr.addr() - base.addr())
    }

    fn at<T>(self, offset: usize) -> *mut T {
        self.0.as_ptr().wrapping_byte_add(offset).cast()
    }

    /// Requires a live initialized object at a safepoint.
    pub(super) unsafe fn is_immortal(self) -> bool {
        // SAFETY: the caller guarantees the header is readable until sweep.
        unsafe { (*self.0.as_ptr()).gc_color & GC_IMMORTAL != 0 }
    }

    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn addr(self) -> usize {
        self.0.as_ptr().addr()
    }
}

/// A completed native UTF-8 result can own its storage or select an
/// immutable leaf. Neither form needs a root before publication.
pub(crate) enum NativeString {
    Built(NativeBuilder),
    Static(&'static ShortLiteral),
}

const INLINE_BYTES: usize = 32 - HEADER_SIZE;

/// The adapter can only append UTF-8. No heap pointer crosses Native cleanup.
pub(crate) struct InlineString {
    bytes: [u8; INLINE_BYTES],
    // The class is fixed by the admitted layout. The page and its next
    // free slot can change during cleanup and must be selected later.
    class: u8,
    len: u8,
    written: u8,
}

impl InlineString {
    pub(super) fn parts(&self) -> (usize, &str) {
        assert_eq!(self.written, self.len);
        // SAFETY: only complete UTF-8 fragments can extend the private prefix.
        let text = unsafe { str::from_utf8_unchecked(&self.bytes[..self.len as usize]) };
        (usize::from(self.class), text)
    }
}

pub(crate) enum NativeBuilder {
    Inline(InlineString),
    Block(StringBuilder),
}

impl NativeBuilder {
    pub(crate) fn new_with_poll<E: From<GcError>>(
        len: u32,
        poll: impl FnOnce(usize) -> Result<(), E>,
    ) -> Result<Self, E> {
        let class = match StringWriter::prepare(len, INLINE_BYTES, poll)? {
            StringDraft::Block(builder) => return Ok(Self::Block(builder)),
            StringDraft::Page(class) => u8::try_from(class).expect("small page class"),
        };
        Ok(Self::Inline(InlineString {
            bytes: [0; INLINE_BYTES],
            class,
            len: len as u8,
            written: 0,
        }))
    }

    pub(crate) fn push(&mut self, text: &str) {
        match self {
            Self::Block(builder) => builder.push(text),
            Self::Inline(out) => {
                let start = out.written as usize;
                let end = start + text.len();
                out.bytes[..out.len as usize][start..end].copy_from_slice(text.as_bytes());
                out.written = end as u8;
            }
        }
    }
}

/// A String in immutable static storage, with room for one UTF-8 byte. The trailing
/// padding is never part of the text, including for the empty string.
#[derive(Debug)]
#[repr(C)]
pub(crate) struct ShortLiteral {
    header: ObjHeader,
    byte: u8,
}

const _: () = {
    assert!(offset_of!(ShortLiteral, byte) == HEADER_SIZE);
    assert!(size_of::<ShortLiteral>() == heap::SHORT_LITERAL_STRIDE);
};

pub(crate) static SHORT_TEXT: [ShortLiteral; heap::EMPTY_LITERAL + 1] = {
    let mut entries = [const { ShortLiteral::new(0, 0) }; heap::EMPTY_LITERAL + 1];
    let mut i = 0;
    while i < heap::EMPTY_LITERAL {
        entries[i] = ShortLiteral::new(i as u8, 1);
        i += 1;
    }
    entries
};

impl ShortLiteral {
    const fn new(byte: u8, len: u32) -> Self {
        Self {
            header: ObjHeader {
                gc_color: GC_IMMORTAL,
                kind: ObjKind::String,
                layout_tag: 0,
                aux: len,
            },
            byte,
        }
    }

    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn owns(ptr: GcPtr) -> bool {
        let slot = GcSlot::from_ptr(ptr);
        SHORT_TEXT.iter().any(|literal| literal.slot() == slot)
    }

    pub(crate) fn lookup(text: &str) -> Option<&'static Self> {
        match text.as_bytes() {
            [] => Some(&SHORT_TEXT[heap::EMPTY_LITERAL]),
            [byte] => Some(&SHORT_TEXT[usize::from(*byte)]),
            _ => None,
        }
    }

    pub(crate) fn slot(&'static self) -> GcSlot {
        // Keep provenance over the whole object including the byte. Marking
        // tests GC_IMMORTAL before attempting an exclusive header borrow.
        GcSlot::from_ptr(GcPtr(NonNull::from(self).cast()))
    }
}

/// A flat string allocation outside the heap until all bytes are initialized.
pub(crate) struct StringBuilder {
    block: Block,
    writer: StringWriter,
}

impl StringBuilder {
    pub(crate) fn new(len: u32) -> Result<Self, GcError> {
        Self::allocate(len, StringWriter::layout(len)?)
    }

    fn allocate(len: u32, layout: Layout) -> Result<Self, GcError> {
        let block = Block::new(layout)?;
        let writer = StringWriter::new(len);
        Ok(Self { block, writer })
    }

    pub(crate) fn output(&mut self) -> StringOutput<'_> {
        // SAFETY: the builder owns this allocation for the duration of the borrow.
        unsafe { self.writer.output(self.block.object_ptr()) }
    }

    pub(crate) fn push(&mut self, text: &str) {
        self.output().push(text);
    }

    pub(super) fn finish(self, immortal: bool) -> Block {
        // SAFETY: the block still owns the writer's slot.
        unsafe {
            self.writer.finish(
                self.block.object_ptr(),
                if immortal { GC_IMMORTAL } else { GC_LARGE },
            )
        };
        self.block
    }
}

pub(super) enum StringDraft {
    Page(usize),
    Block(StringBuilder),
}

pub(super) struct StringWriter {
    len: u32,
    written: u32,
}

impl StringWriter {
    fn placement(len: u32, page_limit: usize) -> Result<Placement, GcError> {
        let layout = Self::layout(len)?;
        let class = if len as usize <= page_limit {
            Classes::string_class(layout)
        } else {
            None
        };
        Ok(Placement::new(layout, class))
    }

    pub(super) fn native_page(len: u64) -> Option<usize> {
        let len = u32::try_from(len).ok()?;
        match Self::placement(len, INLINE_BYTES).ok()? {
            Placement::Page { class } => Some(class),
            Placement::Individual { .. } => None,
        }
    }

    pub(super) fn prepare<E: From<GcError>>(
        len: u32,
        page_limit: usize,
        poll: impl FnOnce(usize) -> Result<(), E>,
    ) -> Result<StringDraft, E> {
        let placement = Self::placement(len, page_limit);
        // Preserve the pre-allocation safepoint even on layout overflow.
        poll(placement.as_ref().map_or(0, |p| p.bytes()))?;
        Ok(match placement? {
            Placement::Page { class } => StringDraft::Page(class),
            Placement::Individual { layout } => {
                StringDraft::Block(StringBuilder::allocate(len, layout)?)
            }
        })
    }

    fn layout(len: u32) -> Result<Layout, GcError> {
        Layout::array::<u8>(len as usize)
            .and_then(|tail| Layout::new::<ObjHeader>().extend(tail))
            .map(|(layout, _)| layout.pad_to_align())
            .map_err(|_| GcError::LayoutOverflow)
    }

    pub(super) fn new(len: u32) -> Self {
        Self { len, written: 0 }
    }

    /// The slot must match this writer and stay exclusive for the borrow.
    pub(super) unsafe fn output(&mut self, ptr: GcPtr) -> StringOutput<'_> {
        StringOutput { ptr, writer: self }
    }

    /// The writer must still own its slot. Flags describe the allocation owner.
    unsafe fn finish(&self, ptr: GcPtr, gc_color: u8) {
        assert_eq!(self.written, self.len);
        let header = ObjHeader {
            gc_color,
            kind: ObjKind::String,
            layout_tag: 0,
            aux: self.len,
        };
        // SAFETY: this slot is aligned and sized for the checked string layout.
        unsafe { ptr.0.as_ptr().write(header) };
    }

    /// The slot must be exclusively reserved from a live page.
    pub(super) unsafe fn finish_page(&self, ptr: GcPtr) {
        // SAFETY: the writer owns the next free slot, with no GC flags.
        unsafe { self.finish(ptr, 0) };
    }
}

/// Exclusive copy destination. The owner retains the length and progress
/// so a fill cannot substitute a different allocation at publication.
pub(crate) struct StringOutput<'a> {
    ptr: GcPtr,
    writer: &'a mut StringWriter,
}

impl StringOutput<'_> {
    pub(crate) fn push(&mut self, text: &str) {
        let writer = &mut self.writer;
        assert!(text.len() <= (writer.len - writer.written) as usize);
        #[cfg(feature = "jit-dump")]
        jit_metrics::record(|c| c.copied_bytes += text.len());
        // SAFETY: the end is bounded by the checked allocation. The pending
        // block has no external aliases, and each input is valid UTF-8.
        unsafe {
            ptr::copy_nonoverlapping(
                text.as_ptr(),
                self.ptr.at(HEADER_SIZE + writer.written as usize),
                text.len(),
            );
        }
        writer.written += text.len() as u32;
    }
}

#[derive(Clone, Copy)]
pub(super) struct ObjectLayout {
    complete: Layout,
    kind: ObjKind,
    flags: u8,
    refs_offset: usize,
    scalars_offset: usize,
    ref_count: u32,
    scalar_count: u32,
}

impl ObjectLayout {
    fn header(self, tag: u16, large: bool) -> ObjHeader {
        let aux = match self.kind {
            ObjKind::Fields => FieldCounts::pack(self.ref_count, self.scalar_count).0,
            ObjKind::WithTailHeader | ObjKind::Future => self.ref_count,
            _ => unreachable!("specialized object initializer"),
        };
        ObjHeader {
            gc_color: self.flags | if large { GC_LARGE } else { 0 },
            kind: self.kind,
            layout_tag: tag,
            aux,
        }
    }

    pub(super) fn new(refs: usize, scalars: usize) -> Result<Self, GcError> {
        Self::with_tails(refs, scalars, false)
    }

    pub(super) fn closure(tag: u16, refs: usize, scalars: usize) -> Result<Self, GcError> {
        Ok(Self {
            flags: if tag == 0 { 0 } else { SHARED_CLOSURE },
            ..Self::new(refs, scalars)?
        })
    }

    pub(super) fn tuple(refs: usize, scalars: usize) -> Result<Self, GcError> {
        Ok(Self {
            flags: TUPLE_VALUE,
            ..Self::new(refs, scalars)?
        })
    }

    pub(super) fn structure(refs: usize, scalars: usize) -> Result<Self, GcError> {
        Ok(Self {
            flags: heap::STRUCT,
            ..Self::new(refs, scalars)?
        })
    }

    pub(super) fn future(refs: usize, scalars: usize) -> Result<Self, GcError> {
        Self::with_tails(refs, scalars, true)
    }

    fn with_tails(refs: usize, scalars: usize, future: bool) -> Result<Self, GcError> {
        let ref_count = u32::try_from(refs).map_err(|_| GcError::LayoutOverflow)?;
        let scalar_count = u32::try_from(scalars).map_err(|_| GcError::LayoutOverflow)?;
        let refs = Layout::array::<GcSlot>(refs).map_err(|_| GcError::LayoutOverflow)?;
        let scalars = Layout::array::<u64>(scalars).map_err(|_| GcError::LayoutOverflow)?;
        let header = Layout::new::<ObjHeader>();
        let compact =
            !future && u16::try_from(ref_count).is_ok() && u16::try_from(scalar_count).is_ok();
        let (prefix, kind) = if compact {
            (header, ObjKind::Fields)
        } else {
            let (prefix, shape) = header
                .extend(Layout::new::<TailHeader>())
                .map_err(|_| GcError::LayoutOverflow)?;
            debug_assert_eq!(shape, TAIL_HEADER);
            let kind = if future {
                ObjKind::Future
            } else {
                ObjKind::WithTailHeader
            };
            (prefix, kind)
        };
        let (layout, refs_offset) = prefix.extend(refs).map_err(|_| GcError::LayoutOverflow)?;
        let (layout, scalars_offset) = layout
            .extend(scalars)
            .map_err(|_| GcError::LayoutOverflow)?;
        if compact {
            debug_assert_eq!(refs_offset, DIRECT_REFS);
            debug_assert_eq!(
                scalars_offset,
                FieldCounts::pack(ref_count, scalar_count).scalar_offset()
            );
        } else {
            debug_assert_eq!(refs_offset, EXTENDED_REFS);
        }
        Ok(Self {
            complete: layout.pad_to_align(),
            kind,
            flags: 0,
            refs_offset,
            scalars_offset,
            ref_count,
            scalar_count,
        })
    }

    pub(super) fn complete(self) -> Layout {
        self.complete
    }
}
