//! Raw allocation owners and typed projections of the drop-free object layout.

use std::{
    alloc::{Layout, alloc, dealloc},
    mem::MaybeUninit,
    ptr::{self, NonNull},
    slice,
};

use crate::kernel::heap::page::{PAGE_BYTES, PageHeader};

use super::{GcError, GcSlot, repeat::RepeatValue};

const GC_MARKED: u8 = 1 << 0;
// Bit 1 is reserved for the optional generational collector's GC_OLD.
const GC_LARGE: u8 = 1 << 2;
const GC_IMMORTAL: u8 = 1 << 3;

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
    String,
    Interface,
}

/// `aux` is the single-tail length or the reference count when both tails exist.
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
            ObjKind::Scalar | ObjKind::String => (0, 0),
            ObjKind::Refs => (SINGLE_REFS, self.aux as usize),
            ObjKind::Interface => (SINGLE_REFS, 1),
            ObjKind::WithTailHeader => (MIXED_REFS, self.aux as usize),
        }
    }
}

/// Additional scalar shape only for mixed or explicitly over-aligned layouts.
#[repr(C)]
struct TailHeader {
    scalar_count: u32,
    scalar_align_log2: u8,
}

const HEADER_SIZE: usize = size_of::<ObjHeader>();
const SINGLE_REFS: usize = HEADER_SIZE.next_multiple_of(align_of::<GcSlot>());
const SINGLE_SCALARS: usize = HEADER_SIZE.next_multiple_of(align_of::<u64>());
const TAIL_HEADER: usize = HEADER_SIZE.next_multiple_of(align_of::<TailHeader>());
const MIXED_REFS: usize =
    (TAIL_HEADER + size_of::<TailHeader>()).next_multiple_of(align_of::<GcSlot>());
const _: () = assert!(HEADER_SIZE == 8);

/// Address of an object header with the backing allocation's provenance. A
/// copied address alone does not establish either ownership or current liveness.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(transparent)]
pub(super) struct GcPtr(NonNull<ObjHeader>);

impl GcPtr {
    /// Initialize the complete matching layout in exclusive, uninitialized storage.
    pub(super) unsafe fn initialize(
        self,
        layout: ObjectLayout,
        tag: u16,
        refs: &[GcSlot],
        scalars: &[u64],
        large: bool,
        immortal: bool,
    ) {
        debug_assert_eq!(layout.ref_count as usize, refs.len());
        debug_assert_eq!(layout.scalar_count as usize, scalars.len());
        debug_assert!(!immortal || (refs.is_empty() && !large));
        let gc_color = if immortal {
            GC_IMMORTAL
        } else if large {
            GC_LARGE
        } else {
            0
        };
        let aux = match layout.kind {
            ObjKind::Scalar => layout.scalar_count,
            ObjKind::Refs | ObjKind::WithTailHeader => layout.ref_count,
            ObjKind::String | ObjKind::Interface => unreachable!("specialized object initializer"),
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
            if let ObjKind::WithTailHeader = layout.kind {
                self.at::<TailHeader>(TAIL_HEADER).write(TailHeader {
                    scalar_count: layout.scalar_count,
                    scalar_align_log2: layout.complete.align().trailing_zeros() as u8,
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

    /// Mark a live object and report whether its tail needs scanning. Only
    /// shared immutable leaves may be visited without exclusive heap access.
    pub(super) unsafe fn mark(self) -> bool {
        // SAFETY: the initialized header is live. Immortal strings may be
        // shared by multiple heaps, so do not form an exclusive reference to one.
        if unsafe { (*self.0.as_ptr()).gc_color } & GC_IMMORTAL != 0 {
            return false;
        }
        // SAFETY: all remaining objects are exclusive to the collecting heap.
        let header = unsafe { &mut *self.0.as_ptr() };
        let color = &mut header.gc_color;
        let first_visit = if *color & GC_LARGE != 0 {
            let was_marked = *color & GC_MARKED != 0;
            *color |= GC_MARKED;
            !was_marked
        } else {
            let (page, offset) = self.page();
            // SAFETY: provenance is from the owning page. Its header is disjoint
            // from all object bytes, and collection has exclusive access.
            unsafe { (&mut *page).mark(offset) }
        };
        first_visit && header.ref_shape().1 != 0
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
        debug_assert!(*color & (GC_IMMORTAL | GC_LARGE) != 0);
        let keep = *color & (GC_IMMORTAL | GC_MARKED) != 0;
        *color &= !GC_MARKED;
        keep
    }

    pub(super) unsafe fn clear_individual_mark(self) {
        // SAFETY: caller keeps the initialized individual block live and exclusive.
        unsafe { (*self.0.as_ptr()).gc_color &= !GC_MARKED };
    }

    /// Change a fresh, unpublished one-ref allocation into an immutable box.
    pub(super) unsafe fn seal_interface(self, application: u32) {
        // SAFETY: caller owns the freshly allocated, unpublished object.
        let header = unsafe { &mut *self.0.as_ptr() };
        debug_assert!(matches!(header.kind, ObjKind::Refs) && header.aux == 1);
        header.kind = ObjKind::Interface;
        header.aux = application;
    }

    pub(super) unsafe fn interface(self) -> Option<(u32, GcSlot)> {
        // SAFETY: caller keeps the initialized object live and readable.
        let header = unsafe { &*self.0.as_ptr() };
        if !matches!(header.kind, ObjKind::Interface) {
            return None;
        }
        // SAFETY: only a sealed one-ref allocation has this kind.
        Some((header.aux, unsafe { self.at::<GcSlot>(SINGLE_REFS).read() }))
    }

    pub(super) unsafe fn tag(self) -> u16 {
        // SAFETY: caller keeps the initialized object readable.
        unsafe { (*self.0.as_ptr()).layout_tag }
    }

    pub(super) unsafe fn refs<'a>(self) -> &'a [GcSlot] {
        // SAFETY: caller ties the result lifetime to nonmutating access to the
        // initialized object and its tail. Shape metadata is immutable.
        let (offset, count) = unsafe { self.ref_shape() };
        if count == 0 {
            return &[];
        }
        // SAFETY: the object was initialized with this exact typed tail.
        unsafe { slice::from_raw_parts(self.at(offset), count) }
    }

    pub(super) unsafe fn scalars<'a>(self) -> &'a [u64] {
        // SAFETY: caller ties the result lifetime to nonmutating access to the
        // initialized object and its tail. Shape metadata is immutable.
        let (offset, count) = unsafe { self.scalar_shape() };
        if count == 0 {
            return &[];
        }
        // SAFETY: the aligned offset and count reproduce the checked Layout.
        unsafe { slice::from_raw_parts(self.at(offset), count) }
    }

    pub(super) unsafe fn set_scalar(self, index: usize, bits: u64) -> Result<(), GcError> {
        // SAFETY: caller owns a live, exclusively accessible scalar tail.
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
            ObjKind::Refs | ObjKind::String | ObjKind::Interface => (0, 0),
            ObjKind::WithTailHeader => {
                // SAFETY: this object kind has an initialized tail shape header.
                let tail = unsafe { &*self.at::<TailHeader>(TAIL_HEADER) };
                let refs_end = MIXED_REFS + header.aux as usize * size_of::<GcSlot>();
                let align = 1usize << tail.scalar_align_log2;
                (refs_end.next_multiple_of(align), tail.scalar_count as usize)
            }
        }
    }

    pub(super) unsafe fn set_ref(self, index: usize, child: GcSlot) -> Result<(), GcError> {
        // SAFETY: caller owns a live, exclusively accessible object.
        if matches!(unsafe { (*self.0.as_ptr()).kind }, ObjKind::Interface) {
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

    fn page(self) -> (*mut PageHeader, usize) {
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
pub(in crate::kernel) struct StringBuilder {
    block: Block,
    len: u32,
    written: u32,
}

impl StringBuilder {
    pub(in crate::kernel) fn new(len: u32) -> Result<Self, GcError> {
        let layout = Layout::new::<ObjHeader>()
            .extend(Layout::array::<u8>(len as usize).map_err(|_| GcError::LayoutOverflow)?)
            .map_err(|_| GcError::LayoutOverflow)?
            .0
            .pad_to_align();
        Ok(Self {
            block: Block::new(layout)?,
            len,
            written: 0,
        })
    }

    pub(in crate::kernel) fn push(&mut self, text: &str) {
        assert!(text.len() <= (self.len - self.written) as usize);
        // SAFETY: the end is bounded by the checked allocation. The pending
        // block has no external aliases, and each input is valid UTF-8.
        unsafe {
            ptr::copy_nonoverlapping(
                text.as_ptr(),
                self.block.base().add(HEADER_SIZE + self.written as usize),
                text.len(),
            );
        }
        self.written += text.len() as u32;
    }

    pub(super) fn finish(self, immortal: bool) -> Block {
        assert_eq!(self.written, self.len);
        let header = ObjHeader {
            gc_color: if immortal { GC_IMMORTAL } else { GC_LARGE },
            kind: ObjKind::String,
            layout_tag: 0,
            aux: self.len,
        };
        // SAFETY: the builder owns a block aligned and sized for this header.
        unsafe { self.block.object_ptr().0.as_ptr().write(header) };
        self.block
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
    pub(super) fn new(value: RepeatValue, count: usize) -> Result<Self, GcError> {
        let (refs, scalars) = match value {
            RepeatValue::Ref(_) => (count, 0),
            RepeatValue::Scalar(_) => (0, count),
        };
        let layout = ObjectLayout::new(refs, scalars, align_of::<u64>())?;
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
    pub(super) fn new(refs: usize, scalars: usize, scalar_align: usize) -> Result<Self, GcError> {
        let ref_count = u32::try_from(refs).map_err(|_| GcError::LayoutOverflow)?;
        let scalar_count = u32::try_from(scalars).map_err(|_| GcError::LayoutOverflow)?;
        if !scalar_align.is_power_of_two() {
            return Err(GcError::LayoutOverflow);
        }
        let refs = Layout::array::<GcSlot>(refs).map_err(|_| GcError::LayoutOverflow)?;
        let scalars = Layout::array::<u64>(scalars)
            .and_then(|layout| layout.align_to(scalar_align))
            .map_err(|_| GcError::LayoutOverflow)?;
        let header = Layout::new::<ObjHeader>();
        let (layout, kind, refs_offset, scalars_offset) = if scalars.align() <= align_of::<u64>()
            && ref_count == 0
        {
            let (layout, offset) = header
                .extend(scalars)
                .map_err(|_| GcError::LayoutOverflow)?;
            debug_assert_eq!(offset, SINGLE_SCALARS);
            (layout, ObjKind::Scalar, 0, offset)
        } else if scalars.align() <= align_of::<u64>() && scalar_count == 0 {
            let (layout, offset) = header.extend(refs).map_err(|_| GcError::LayoutOverflow)?;
            debug_assert_eq!(offset, SINGLE_REFS);
            (layout, ObjKind::Refs, offset, 0)
        } else {
            let (layout, shape) = header
                .extend(Layout::new::<TailHeader>())
                .map_err(|_| GcError::LayoutOverflow)?;
            let (layout, refs_offset) = layout.extend(refs).map_err(|_| GcError::LayoutOverflow)?;
            // The scalar-offset decoder rounds up to the complete alignment.
            let scalars = scalars
                .align_to(layout.align())
                .map_err(|_| GcError::LayoutOverflow)?;
            let (layout, scalars_offset) = layout
                .extend(scalars)
                .map_err(|_| GcError::LayoutOverflow)?;
            debug_assert_eq!(shape, TAIL_HEADER);
            debug_assert_eq!(refs_offset, MIXED_REFS);
            (layout, ObjKind::WithTailHeader, refs_offset, scalars_offset)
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
