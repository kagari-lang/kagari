//! Raw allocation owners and typed projections of managed object layouts.

use std::{
    alloc::{Layout, alloc, dealloc},
    mem::MaybeUninit,
    ptr::{self, NonNull},
    slice,
};

use crate::{
    heap::page::{PAGE_BYTES, PageHeader},
    host::HostHandle,
};

use super::{GcError, GcSlot, InterfaceReceiver, repeat::RepeatValue};

pub(crate) mod native;

type EdgeVisitor<'a> = dyn FnMut(&[GcSlot]) -> Result<(), GcError> + 'a;

const GC_MARKED: u8 = 1 << 0;
// Bit 1 is reserved for the optional generational collector's GC_OLD.
const GC_LARGE: u8 = 1 << 2;
const GC_IMMORTAL: u8 = 1 << 3;
// Semantic flag, independent of collector state and physical tail kind.
const TUPLE_VALUE: u8 = 1 << 4;
const INTERFACE_SCALAR: u16 = 1;

/// Owns exactly one allocator block and its deallocation layout.
#[derive(Debug)]
pub(super) struct Block(NonNull<u8>, Layout);

// SAFETY: moving an owning allocation token does not dereference its contents.
// Only empty pages enter the shared pool; old slot bytes are never read on reuse.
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
        // SAFETY: this is the original allocation pointer and its exact layout.
        unsafe { dealloc(self.base(), self.1) };
    }
}

#[repr(u8)]
#[derive(Clone, Copy)]
enum ObjKind {
    Scalar,
    Refs,
    WithTailHeader,
    Future,
    String,
    Interface,
    HostHandle,
    Native,
    RetiredNative,
}

/// `aux` is kind-specific: tail length/count, interface witness, or Native trace flag.
#[repr(C)]
struct ObjHeader {
    gc_color: u8,
    kind: ObjKind,
    layout_tag: u16,
    aux: u32,
}

impl ObjHeader {
    fn ref_shape(&self) -> (usize, usize) {
        match self.kind {
            ObjKind::Scalar
            | ObjKind::String
            | ObjKind::HostHandle
            | ObjKind::Native
            | ObjKind::RetiredNative => (0, 0),
            ObjKind::Refs => (SINGLE_REFS, self.aux as usize),
            ObjKind::Interface if self.layout_tag != INTERFACE_SCALAR => (SINGLE_REFS, 1),
            ObjKind::Interface => (0, 0),
            ObjKind::WithTailHeader | ObjKind::Future => (MIXED_REFS, self.aux as usize),
        }
    }

    fn needs_scan(&self) -> bool {
        match self.kind {
            ObjKind::Native => self.aux != 0,
            _ => self.ref_shape().1 != 0,
        }
    }
}

/// Additional scalar length for objects with both tails.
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
pub(super) const SINGLE_REFS: usize = HEADER_SIZE.next_multiple_of(align_of::<GcSlot>());
pub(super) const SINGLE_SCALARS: usize = HEADER_SIZE.next_multiple_of(align_of::<u64>());
const TAIL_HEADER: usize = HEADER_SIZE.next_multiple_of(align_of::<TailHeader>());
const MIXED_REFS: usize =
    (TAIL_HEADER + size_of::<TailHeader>()).next_multiple_of(align_of::<GcSlot>());
const _: () = assert!(HEADER_SIZE == 8);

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
const INLINE: usize = 1;
const HAS_PAYLOAD: usize = 1 << 1;
const TAG_SHIFT: u32 = 2;
// Keep the sign bit of the 33-bit payload at the top of the word. The extra
// bit distinguishes a sign-extended negative i32 from the same low u32 bits.
const PAYLOAD_SHIFT: u32 = u64::BITS - 33;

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

    pub(crate) fn is_inline(self) -> bool {
        cfg!(target_pointer_width = "64") && self.0.raw.addr() & INLINE != 0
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
    /// Initialize the complete matching layout in exclusive, uninitialized storage.
    pub(super) unsafe fn initialize(
        self,
        layout: ObjectLayout,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
        large: bool,
    ) {
        debug_assert_eq!(layout.ref_count as usize, refs.len());
        debug_assert_eq!(layout.scalar_count as usize, scalars.len());
        let gc_color = if large { GC_LARGE } else { 0 };
        let aux = match layout.kind {
            ObjKind::Scalar => layout.scalar_count,
            ObjKind::Refs | ObjKind::WithTailHeader | ObjKind::Future => layout.ref_count,
            ObjKind::String
            | ObjKind::Interface
            | ObjKind::HostHandle
            | ObjKind::Native
            | ObjKind::RetiredNative => {
                unreachable!("specialized object initializer")
            }
        };
        // SAFETY: the caller owns a block sufficient for this exact layout.
        // Offsets come from Layout, and the initializer slices don't alias it.
        unsafe {
            self.0.as_ptr().write(ObjHeader {
                gc_color,
                kind: layout.kind,
                layout_tag: tag,
                aux,
            });
            if matches!(layout.kind, ObjKind::WithTailHeader | ObjKind::Future) {
                self.at::<TailHeader>(TAIL_HEADER).write(TailHeader {
                    scalar_count: layout.scalar_count,
                });
            }
            if !refs.is_empty() {
                ptr::copy_nonoverlapping(refs.as_ptr(), self.at(layout.refs_offset), refs.len());
            }
            if !scalars.is_empty() {
                ptr::copy_nonoverlapping(
                    scalars.as_ptr(),
                    self.at(layout.scalars_offset),
                    scalars.len(),
                );
            }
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
    pub(super) unsafe fn mark(self) -> bool {
        // SAFETY: the initialized header is live. Immortal strings may be
        // shared by multiple heaps, so do not form an exclusive reference to one.
        let header = unsafe { &*self.0.as_ptr() };
        if header.gc_color & GC_IMMORTAL != 0 {
            return false;
        }
        if header.gc_color & GC_LARGE != 0 {
            // SAFETY: individually owned objects keep the mark in their header.
            let header = unsafe { &mut *self.0.as_ptr() };
            let was_marked = header.gc_color & GC_MARKED != 0;
            header.gc_color |= GC_MARKED;
            return !was_marked && header.needs_scan();
        }
        let (page, offset) = self.page();
        // SAFETY: provenance is from the owning page. Its header is disjoint
        // from all object bytes, and collection has exclusive access.
        let first_visit = unsafe { (&mut *page).mark(offset) };
        first_visit && header.needs_scan()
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

    pub(super) unsafe fn sweep_individual(self) -> bool {
        // SAFETY: caller keeps the initialized individual block live and exclusive.
        let color = unsafe { &mut (*self.0.as_ptr()).gc_color };
        debug_assert_eq!(*color & (GC_IMMORTAL | GC_LARGE), GC_LARGE);
        let keep = *color & GC_MARKED != 0;
        *color &= !GC_MARKED;
        keep
    }

    pub(super) unsafe fn clear_individual_mark(self) {
        // SAFETY: caller keeps the initialized individual block live and exclusive.
        unsafe { (*self.0.as_ptr()).gc_color &= !GC_MARKED };
    }

    /// The caller owns a reserved, unpublished slot on a live page.
    pub(super) unsafe fn keep_reserved_page_slot(self) {
        let (page, offset) = self.page();
        // SAFETY: a reservation has an occupied bit even before its object
        // header exists. Collection exclusively owns the page bitmap.
        unsafe { (&mut *page).mark(offset) };
    }

    /// Seal a fresh one-field allocation without changing its tail layout.
    pub(super) unsafe fn seal_interface(self, application: u32) {
        // SAFETY: caller owns the freshly allocated, unpublished object.
        let header = unsafe { &mut *self.0.as_ptr() };
        debug_assert!(matches!(header.kind, ObjKind::Refs | ObjKind::Scalar) && header.aux == 1);
        if matches!(header.kind, ObjKind::Scalar) {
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
                InterfaceReceiver::Scalar(self.at::<u64>(SINGLE_SCALARS).read())
            } else {
                InterfaceReceiver::Ref(self.at::<GcSlot>(SINGLE_REFS).read())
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

    pub(super) unsafe fn seal_tuple(self) {
        // SAFETY: only the owner of a freshly initialized tail may seal it.
        unsafe { (*self.0.as_ptr()).gc_color |= TUPLE_VALUE };
    }

    pub(super) unsafe fn is_tuple(self) -> bool {
        // SAFETY: the caller keeps the initialized header readable.
        unsafe { (*self.0.as_ptr()).gc_color & TUPLE_VALUE != 0 }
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

    pub(super) unsafe fn visit_edges(
        self,
        visit: &mut impl FnMut(&[GcSlot]) -> Result<(), GcError>,
    ) -> Result<(), GcError> {
        // SAFETY: the caller keeps the object live and never mutates its edges
        // during the walk. Do not hold a header borrow across visitor calls:
        // the marker can encounter a back edge and update this header's mark.
        let kind = unsafe { (*self.0.as_ptr()).kind };
        if matches!(kind, ObjKind::Native) {
            // SAFETY: only fully initialized objects have this kind.
            unsafe { self.visit_native_edges(visit) }
        } else {
            // SAFETY: this lends only the tail, not the header or the page bitmap.
            let edges = unsafe { self.refs() };
            if edges.is_empty() {
                Ok(())
            } else {
                visit(edges)
            }
        }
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

    pub(super) unsafe fn set_scalar(self, index: usize, bits: u64) -> Result<(), GcError> {
        // SAFETY: the initialized header is live, including for shared literals.
        let header = unsafe { &*self.0.as_ptr() };
        if header.gc_color & (GC_IMMORTAL | TUPLE_VALUE) != 0
            || matches!(
                header.kind,
                ObjKind::Future | ObjKind::HostHandle | ObjKind::Native | ObjKind::RetiredNative
            )
        {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: for remaining objects the caller owns the live scalar tail.
        let (offset, count) = unsafe { self.scalar_shape() };
        if index >= count {
            return Err(GcError::InvalidIndex);
        }
        // SAFETY: index is inside the checked, aligned scalar tail.
        unsafe { self.at::<u64>(offset).add(index).write(bits) };
        Ok(())
    }

    unsafe fn scalar_shape(self) -> (usize, usize) {
        // SAFETY: caller keeps the initialized object readable.
        let header = unsafe { &*self.0.as_ptr() };
        match header.kind {
            ObjKind::Scalar => (SINGLE_SCALARS, header.aux as usize),
            ObjKind::Refs
            | ObjKind::String
            | ObjKind::Interface
            | ObjKind::HostHandle
            | ObjKind::Native
            | ObjKind::RetiredNative => (0, 0),
            ObjKind::WithTailHeader | ObjKind::Future => {
                // SAFETY: this object kind has an initialized tail shape header.
                let tail = unsafe { &*self.at::<TailHeader>(TAIL_HEADER) };
                let refs_end = MIXED_REFS + header.aux as usize * size_of::<GcSlot>();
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
                ObjKind::Interface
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

    pub(super) unsafe fn string<'a>(self) -> Result<&'a str, GcError> {
        // SAFETY: caller has a live header and keeps the object readable for 'a.
        let header = unsafe { &*self.0.as_ptr() };
        if !matches!(header.kind, ObjKind::String) {
            return Err(GcError::InvalidSlot);
        }
        // SAFETY: only a completed string builder installs this kind; it wrote
        // exactly `aux` initialized UTF-8 bytes, which are never changed.
        Ok(unsafe {
            let bytes = slice::from_raw_parts(self.at(HEADER_SIZE), header.aux as usize);
            str::from_utf8_unchecked(bytes)
        })
    }

    pub(super) fn page(self) -> (*mut PageHeader, usize) {
        let ptr = self.0.as_ptr();
        let base = ptr.map_addr(|addr| addr & !(PAGE_BYTES - 1));
        (base.cast(), ptr.addr() - base.addr())
    }

    fn at<T>(self, offset: usize) -> *mut T {
        self.0.as_ptr().wrapping_byte_add(offset).cast()
    }

    #[cfg(test)]
    pub(super) fn addr(self) -> usize {
        self.0.as_ptr().addr()
    }
}

/// A flat string allocation outside the heap until all bytes are initialized.
pub(crate) struct StringBuilder {
    block: Block,
    writer: StringWriter,
}

impl StringBuilder {
    pub(crate) fn new(len: u32) -> Result<Self, GcError> {
        Self::new_with_poll(len, |_| Ok(()))
    }

    pub(crate) fn new_with_poll<E: From<GcError>>(
        len: u32,
        poll: impl FnOnce(usize) -> Result<(), E>,
    ) -> Result<Self, E> {
        let layout = StringWriter::layout(len);
        poll_before_allocation(poll, layout)?;
        let block = Block::new(layout?)?;
        let writer = StringWriter::new(len);
        Ok(Self { block, writer })
    }

    pub(crate) fn push(&mut self, text: &str) {
        // SAFETY: the block owns this writer's unpublished slot.
        unsafe { self.writer.push(self.block.object_ptr(), text) };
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

pub(super) struct StringWriter {
    len: u32,
    written: u32,
}

impl StringWriter {
    pub(super) fn layout(len: u32) -> Result<Layout, GcError> {
        Layout::array::<u8>(len as usize)
            .and_then(|tail| Layout::new::<ObjHeader>().extend(tail))
            .map(|(layout, _)| layout.pad_to_align())
            .map_err(|_| GcError::LayoutOverflow)
    }

    pub(super) fn new(len: u32) -> Self {
        Self { len, written: 0 }
    }

    /// The writer must have exclusive access to this unpublished allocation.
    pub(super) unsafe fn push(&mut self, ptr: GcPtr, text: &str) {
        assert!(text.len() <= (self.len - self.written) as usize);
        // SAFETY: the end is bounded by the checked allocation. The pending
        // block has no external aliases, and each input is valid UTF-8.
        unsafe {
            ptr::copy_nonoverlapping(
                text.as_ptr(),
                ptr.at(HEADER_SIZE + self.written as usize),
                text.len(),
            );
        }
        self.written += text.len() as u32;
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
        // SAFETY: the page reservation owns this slot and retains no GC flags.
        unsafe { self.finish(ptr, 0) };
    }
}

/// Builds a single typed tail outside the collector's allocation lists.
/// Until the last chunk is initialized, dropping this owner just frees bytes.
pub(super) struct RepeatBuilder {
    block: Block,
    layout: ObjectLayout,
    value: RepeatValue,
    count: usize,
    written: usize,
}

impl RepeatBuilder {
    pub(super) fn new<E: From<GcError>>(
        value: RepeatValue,
        count: usize,
        poll: impl FnOnce(usize) -> Result<(), E>,
    ) -> Result<Self, E> {
        let (refs, scalars) = match value {
            RepeatValue::Ref(_) => (count, 0),
            RepeatValue::Scalar(_) => (0, count),
        };
        let layout = ObjectLayout::new(refs, scalars);
        poll_before_allocation(poll, layout.map(ObjectLayout::complete))?;
        let layout = layout?;
        Ok(Self {
            block: Block::new(layout.complete())?,
            layout,
            value,
            count,
            written: 0,
        })
    }

    pub(super) fn append(&mut self, count: usize) {
        assert!(count <= self.count - self.written);
        let base = self.block.base();
        // SAFETY: the layout was built for this exact carrier and bounds the
        // appended range. The unpublished allocation has no tail aliases.
        unsafe {
            match self.value {
                RepeatValue::Ref(slot) => {
                    let tail = base
                        .add(self.layout.refs_offset)
                        .cast::<MaybeUninit<GcSlot>>();
                    slice::from_raw_parts_mut(tail.add(self.written), count)
                        .fill(MaybeUninit::new(slot));
                }
                RepeatValue::Scalar(bits) => {
                    let tail = base
                        .add(self.layout.scalars_offset)
                        .cast::<MaybeUninit<u64>>();
                    slice::from_raw_parts_mut(tail.add(self.written), count)
                        .fill(MaybeUninit::new(bits));
                }
            }
        }
        self.written += count;
    }

    pub(super) fn finish(self) -> Block {
        assert_eq!(self.written, self.count);
        let header = ObjHeader {
            gc_color: GC_LARGE,
            kind: self.layout.kind,
            layout_tag: 0,
            aux: self.layout.ref_count + self.layout.scalar_count,
        };
        // SAFETY: the exclusive block was laid out for this header and has a
        // fully initialized, single typed tail.
        unsafe { self.block.object_ptr().0.as_ptr().write(header) };
        self.block
    }
}

#[derive(Clone, Copy)]
pub(super) struct ObjectLayout {
    complete: Layout,
    kind: ObjKind,
    refs_offset: usize,
    scalars_offset: usize,
    ref_count: u32,
    scalar_count: u32,
}

impl ObjectLayout {
    pub(super) fn new(refs: usize, scalars: usize) -> Result<Self, GcError> {
        Self::with_tails(refs, scalars, false)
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
        let (layout, kind, refs_offset, scalars_offset) = if !future && ref_count == 0 {
            let (layout, offset) = header
                .extend(scalars)
                .map_err(|_| GcError::LayoutOverflow)?;
            debug_assert_eq!(offset, SINGLE_SCALARS);
            (layout, ObjKind::Scalar, 0, offset)
        } else if !future && scalar_count == 0 {
            let (layout, offset) = header.extend(refs).map_err(|_| GcError::LayoutOverflow)?;
            debug_assert_eq!(offset, SINGLE_REFS);
            (layout, ObjKind::Refs, offset, 0)
        } else {
            let (layout, shape) = header
                .extend(Layout::new::<TailHeader>())
                .map_err(|_| GcError::LayoutOverflow)?;
            let (layout, refs_offset) = layout.extend(refs).map_err(|_| GcError::LayoutOverflow)?;
            let (layout, scalars_offset) = layout
                .extend(scalars)
                .map_err(|_| GcError::LayoutOverflow)?;
            debug_assert_eq!(shape, TAIL_HEADER);
            debug_assert_eq!(refs_offset, MIXED_REFS);
            let kind = if future {
                ObjKind::Future
            } else {
                ObjKind::WithTailHeader
            };
            (layout, kind, refs_offset, scalars_offset)
        };
        Ok(Self {
            complete: layout.pad_to_align(),
            kind,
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

fn poll_before_allocation<E>(
    poll: impl FnOnce(usize) -> Result<(), E>,
    layout: Result<Layout, GcError>,
) -> Result<(), E> {
    // Preserve the pre-allocation safepoint even on layout overflow, without
    // estimating pressure for an allocation that cannot happen.
    poll(layout.map_or(0, |layout| layout.size()))
}
