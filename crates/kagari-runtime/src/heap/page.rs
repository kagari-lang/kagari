//! Page geometry, bitmap allocation, and bounded page recycling.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use kagari_exec::jit::{BitmapSlot, JitBanks};
#[cfg(any(test, feature = "gc-stress"))]
use std::collections::HashSet;
use std::{
    alloc::Layout,
    mem::offset_of,
    ptr,
    sync::{Arc, Mutex},
};

use crate::heap::storage::{Block, GcPtr};

use super::{GcError, GcHeap};

pub(super) const PAGE_BYTES: usize = 4096;
pub(super) const DATA_OFFSET: usize = 128;
// Admission and slot addressing share this table across codegen units.
pub(super) static SLOT_SIZES: [usize; 7] = [16, 32, 48, 64, 128, 256, 512];
const ALIGN: usize = 16;
const WORDS: usize = 4;
const MASK_BITS: usize = u64::BITS as usize;
const POOL_LIMIT: usize = 7;
const PAGE_LAYOUT: Layout = match Layout::from_size_align(PAGE_BYTES, PAGE_BYTES) {
    Ok(layout) => layout,
    Err(_) => panic!("invalid GC page layout"),
};

#[repr(C, align(64))]
pub(super) struct PageHeader {
    occupied: [u64; WORDS],
    marked: [u64; WORDS],
    old: [u64; WORDS],
    slot_size: u16,
    slot_count: u16,
}

const _: () = {
    assert!(size_of::<PageHeader>() == DATA_OFFSET);
    assert!(align_of::<PageHeader>() == 64);
    assert!(offset_of!(PageHeader, occupied) == 0);
    assert!(offset_of!(PageHeader, marked) == 32);
    assert!(offset_of!(PageHeader, old) == 64);
    assert!(DATA_OFFSET.is_multiple_of(ALIGN));
    let mut class = 0;
    while class < SLOT_SIZES.len() {
        let stride = SLOT_SIZES[class];
        assert!(stride.is_multiple_of(ALIGN));
        assert!((PAGE_BYTES - DATA_OFFSET) / stride <= WORDS * MASK_BITS);
        class += 1;
    }
};

impl PageHeader {
    fn new(class: usize) -> Self {
        let slot_size = SLOT_SIZES[class];
        Self {
            occupied: [0; WORDS],
            marked: [0; WORDS],
            old: [0; WORDS],
            slot_size: slot_size as u16,
            slot_count: ((PAGE_BYTES - DATA_OFFSET) / slot_size) as u16,
        }
    }

    fn valid_bits(&self, word: usize) -> u64 {
        let remaining = usize::from(self.slot_count).saturating_sub(word * MASK_BITS);
        match remaining {
            0 => 0,
            1..64 => (1 << remaining) - 1,
            _ => u64::MAX,
        }
    }

    fn slot_bit(&self, addr_offset: usize) -> (usize, u64) {
        let stride = usize::from(self.slot_size);
        let data = addr_offset - DATA_OFFSET;
        let slot = data / stride;
        debug_assert!(data.is_multiple_of(stride) && slot < usize::from(self.slot_count));
        let word = slot / MASK_BITS;
        let mask = 1 << (slot % MASK_BITS);
        debug_assert_ne!(self.occupied[word] & mask, 0);
        (word, mask)
    }

    pub(super) fn mark(&mut self, addr_offset: usize) -> bool {
        let (word, mask) = self.slot_bit(addr_offset);
        let already_marked = self.marked[word] & mask != 0;
        self.marked[word] |= mask;
        !already_marked
    }

    pub(super) fn is_marked(&self, addr_offset: usize) -> bool {
        let (word, mask) = self.slot_bit(addr_offset);
        self.marked[word] & mask != 0
    }
}

/// Raw, untyped page storage that can be shared by heaps on different threads.
/// The bounded cache never exposes the contents of a page from another heap.
#[derive(Clone, Default)]
pub(crate) struct PagePool(Arc<Mutex<Vec<Block>>>);

impl PagePool {
    fn acquire(&self) -> Result<Block, GcError> {
        let block = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop();
        match block {
            Some(block) => Ok(block),
            None => Block::new(PAGE_LAYOUT),
        }
    }

    fn release(&self, block: Block) {
        let mut pages = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if pages.len() < POOL_LIMIT && pages.try_reserve(1).is_ok() {
            pages.push(block);
        }
    }
}

struct Page {
    block: Block,
    // First word with space, or WORDS for a full page.
    word: usize,
}

impl Page {
    fn new(class: usize, block: Block) -> Self {
        // SAFETY: the pool hands out exclusive, 4096-byte aligned page allocations.
        unsafe {
            block
                .base()
                .cast::<PageHeader>()
                .write(PageHeader::new(class))
        };
        Self { block, word: 0 }
    }

    fn header(&self) -> &PageHeader {
        // SAFETY: this block contains an initialized header at its aligned base.
        unsafe { &*self.block.base().cast() }
    }

    fn header_mut(&mut self) -> &mut PageHeader {
        // SAFETY: exclusive Page access during allocation or sweep, not marking.
        unsafe { &mut *self.block.base().cast() }
    }

    fn free_bits(&self) -> u64 {
        let header = self.header();
        header.valid_bits(self.word) & !header.occupied[self.word]
    }

    fn active_word(&self) -> ActiveWord {
        let free = self.free_bits();
        debug_assert_ne!(free, 0);
        let offset = self.word * MASK_BITS * usize::from(self.header().slot_size);
        // SAFETY: a nonempty word begins at a complete slot in this page.
        let base = unsafe { self.block.slot_ptr(DATA_OFFSET + offset) };
        ActiveWord {
            base: Some(base),
            free,
        }
    }

    fn commit_word(&mut self, free: u64) {
        let word = self.word;
        let header = self.header_mut();
        // The active word is exact, including holes from the last sweep.
        let occupied = header.valid_bits(word) & !free;
        debug_assert_eq!(header.occupied[word] & !occupied, 0);
        header.occupied[word] = occupied;
    }

    fn seek_free_word(&mut self) {
        while self.word < WORDS && self.free_bits() == 0 {
            self.word += 1;
        }
    }

    fn release(&mut self, offset: usize) {
        let header = self.header_mut();
        let (word, mask) = header.slot_bit(offset);
        header.occupied[word] &= !mask;
        self.word = 0;
        self.seek_free_word();
    }

    fn is_full(&self) -> bool {
        self.word == WORDS
    }

    // A page that did not fill since the preceding sweep cannot earn
    // another empty cycle. Reject it before rebuilding the free cursor.
    fn sweep(&mut self, spare: bool, reserved: Option<GcPtr>) -> Option<usize> {
        let may_reuse = spare && self.is_full();
        let private = reserved.and_then(|ptr| {
            let (base, offset) = ptr.page();
            (self.block.base().cast() == base).then(|| self.header().slot_bit(offset))
        });
        let header = self.header();
        let stride = usize::from(header.slot_size);
        for word in 0..WORDS {
            let mut promoted = header.marked[word] & !header.old[word];
            while promoted != 0 {
                let slot = word * MASK_BITS + promoted.trailing_zeros() as usize;
                // SAFETY: only initialized slots were marked. Their headers
                // are disjoint from the page header and the private writer.
                unsafe { self.block.slot_ptr(DATA_OFFSET + slot * stride).promote() };
                promoted &= promoted - 1;
            }
        }
        let header = self.header_mut();
        header.old = header.marked;
        header.occupied = header.marked;
        if let Some((word, bit)) = private {
            header.occupied[word] |= bit;
        }
        header.marked = [0; WORDS];
        let live: usize = header
            .occupied
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum();
        if live == 0 && !may_reuse {
            return None;
        }
        let bytes = live * usize::from(header.slot_size);
        self.word = 0;
        self.seek_free_word();
        Some(bytes)
    }
}

// The sole uncommitted occupancy word in a class. The base names the
// first slot it describes, independent of moves of the page owner.
// Generated code may read free before testing availability, so even
// the inactive state owns an initialized zero mask.
#[derive(Default)]
struct ActiveWord {
    base: Option<GcPtr>,
    free: u64,
}

#[derive(Default)]
struct Class {
    pages: Vec<Page>,
    // Available pages are a prefix; allocation never scans full pages.
    available: usize,
    active: ActiveWord,
}

impl Class {
    fn allocate(&mut self, class: usize, pool: Option<&PagePool>) -> Result<GcPtr, GcError> {
        if self.available == 0 {
            self.pages
                .try_reserve(1)
                .map_err(|_| GcError::AllocationFailure)?;
            let block = match pool {
                Some(pool) => pool.acquire()?,
                None => Block::new(PAGE_LAYOUT)?,
            };
            let page = Page::new(class, block);
            #[cfg(feature = "jit-dump")]
            jit_metrics::record(|c| c.pages += 1);
            self.pages.push(page);
            let last = self.pages.len() - 1;
            self.pages.swap(0, last);
            self.available = 1;
            self.activate();
        }
        Ok(self.take_slot(class).expect("available page"))
    }

    fn activate(&mut self) {
        self.active = self.pages[..self.available]
            .last()
            .map(Page::active_word)
            .unwrap_or_default();
    }

    fn take_slot(&mut self, class: usize) -> Option<GcPtr> {
        let word = &mut self.active;
        let base = word.base?;
        debug_assert_ne!(word.free, 0);
        debug_assert_eq!(
            usize::from(self.pages[self.available - 1].header().slot_size),
            SLOT_SIZES[class]
        );
        let bit = word.free.trailing_zeros() as usize;
        word.free &= word.free - 1;
        // SAFETY: the mask covers only complete slots of this class.
        // The page stays attached through the last allocation in it.
        let ptr = unsafe { base.word_slot(bit * SLOT_SIZES[class]) };
        if word.free == 0 {
            self.advance();
        }
        Some(ptr)
    }

    // Only an exhausted word can change the active page. Publish it
    // before selecting the next word or returning to the available prefix.
    #[inline(never)]
    fn advance(&mut self) {
        let page = &mut self.pages[self.available - 1];
        page.commit_word(0);
        page.word += 1;
        page.seek_free_word();
        if page.is_full() {
            self.available -= 1;
        }
        self.activate();
    }

    fn sweep(
        &mut self,
        pool: Option<&PagePool>,
        available_bytes: &mut usize,
        reserved: Option<GcPtr>,
    ) -> usize {
        self.active = ActiveWord::default();
        self.available = 0;
        let mut empty = 0;
        let mut bytes = 0;
        let mut index = 0;
        while index < self.pages.len() {
            let page = &mut self.pages[index];
            // Only recycle into a class with at least one page of live
            // demand. Back each spare by one global page of live slots.
            let Some(page_bytes) = page.sweep(
                bytes >= PAGE_BYTES && *available_bytes >= PAGE_BYTES,
                reserved,
            ) else {
                let page = self.pages.swap_remove(index);
                if let Some(pool) = pool {
                    pool.release(page.block);
                }
                continue;
            };
            *available_bytes += page_bytes;
            bytes += page_bytes;
            if !page.is_full() {
                self.pages.swap(index, self.available);
                if page_bytes == 0 {
                    // Allocation takes the last available page. Fill holes first.
                    self.pages.swap(self.available, empty);
                    *available_bytes -= PAGE_BYTES;
                    empty += 1;
                }
                self.available += 1;
            }
            index += 1;
        }
        self.activate();
        bytes
    }

    // Only the last available page can have an uncommitted word.
    fn commit_active(&mut self) {
        if self.active.base.is_some() {
            self.pages[self.available - 1].commit_word(self.active.free);
        }
    }

    fn release(&mut self, ptr: GcPtr) {
        // A string rollback can make a previously full page active.
        self.commit_active();
        let (base, offset) = ptr.page();
        let index = self
            .pages
            .iter()
            .position(|page| page.block.base().cast() == base)
            .expect("live reservation page");
        self.pages[index].release(offset);
        if index >= self.available {
            self.pages.swap(index, self.available);
            self.available += 1;
        }
        self.activate();
    }
}

#[derive(Default)]
pub(super) struct Classes([Class; SLOT_SIZES.len()]);

impl GcHeap {
    // Leaf moves and direct stores can revoke reservations below pending
    // frames. All other pacing facts remain valid until a rooted transfer.
    // Renew the raw heap projection after every borrow, even on a miss.
    #[inline]
    pub(crate) fn renew_leaf(&mut self, banks: &mut JitBanks) {
        if self.dirty.full_required {
            banks.ceiling = 0;
        }
        banks.heap = ptr::from_mut(self).cast();
    }

    // Link these process-local offsets from the actual owner. A class
    // holds its word in place while the page vector can move or grow.
    pub(super) fn bitmap(index: usize) -> Option<BitmapSlot> {
        let stride = SLOT_SIZES[index];
        let word = offset_of!(Self, classes)
            + offset_of!(Classes, 0)
            + index * size_of::<Class>()
            + offset_of!(Class, active);
        Some(BitmapSlot {
            stride: stride.try_into().ok()?,
            live: offset_of!(Self, live_bytes).try_into().ok()?,
            base: (word + offset_of!(ActiveWord, base)).try_into().ok()?,
            free: (word + offset_of!(ActiveWord, free)).try_into().ok()?,
            #[cfg(feature = "jit-dump")]
            counter: (offset_of!(JitBanks, inline_hits) + index * size_of::<usize>())
                .try_into()
                .ok(),
            #[cfg(not(feature = "jit-dump"))]
            counter: None,
        })
    }
}

impl Classes {
    #[cfg(all(feature = "jit-dump", feature = "gc-stats"))]
    pub(super) fn census(&self) -> [usize; 3] {
        let mut counts = [0; 3];
        for page in self.0.iter().flat_map(|class| &class.pages) {
            let header = page.header();
            for i in 0..WORDS {
                let young = !header.old[i];
                counts[0] += header.marked[i].count_ones() as usize;
                counts[1] += (header.marked[i] & young).count_ones() as usize;
                counts[2] += (header.occupied[i] & young).count_ones() as usize;
            }
        }
        counts
    }

    /// Visit only committed occupancy, before marking or after sweep.
    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn check_occupancy(
        &self,
        occupied: &mut HashSet<usize>,
        private: Option<GcPtr>,
    ) -> usize {
        let mut bytes = 0;
        for (class, stride) in self.0.iter().zip(SLOT_SIZES) {
            assert!(class.available <= class.pages.len());
            let active = class.pages[..class.available]
                .last()
                .map(Page::active_word)
                .unwrap_or_default();
            assert_eq!(active.base, class.active.base);
            assert_eq!(active.free, class.active.free);
            for (index, page) in class.pages.iter().enumerate() {
                let header = page.header();
                assert_eq!(usize::from(header.slot_size), stride);
                assert_eq!(
                    usize::from(header.slot_count),
                    (PAGE_BYTES - DATA_OFFSET) / stride
                );
                assert_eq!(header.marked, [0; WORDS]);
                assert_eq!(page.is_full(), index >= class.available);
                for (word, mut bits) in header.occupied.into_iter().enumerate() {
                    assert_eq!(bits & !header.valid_bits(word), 0);
                    assert_eq!(header.old[word] & !bits, 0);
                    while bits != 0 {
                        let slot = word * MASK_BITS + bits.trailing_zeros() as usize;
                        // SAFETY: occupancy proves the slot belongs to this page.
                        let ptr = unsafe { page.block.slot_ptr(DATA_OFFSET + slot * stride) };
                        let old = header.old[word] & (1 << (slot % MASK_BITS)) != 0;
                        if Some(ptr) == private {
                            assert!(!old);
                        } else {
                            // SAFETY: the only uninitialized slot was excluded.
                            assert_eq!(unsafe { ptr.is_old() }, old);
                        }
                        assert!(occupied.insert(ptr.addr()));
                        bytes += stride;
                        bits &= bits - 1;
                    }
                }
            }
        }
        bytes
    }

    #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
    pub(super) fn attached_bytes(&self) -> usize {
        self.0.iter().map(|class| class.pages.len()).sum::<usize>() * PAGE_BYTES
    }

    pub(super) fn class_for(layout: Layout) -> Option<usize> {
        if layout.align() > ALIGN {
            return None;
        }
        SLOT_SIZES.iter().position(|&size| layout.size() <= size)
    }

    #[inline]
    pub(super) fn existing(&mut self, class: usize) -> Option<GcPtr> {
        self.0[class].take_slot(class)
    }

    pub(super) fn allocate(
        &mut self,
        class: usize,
        pool: Option<&PagePool>,
    ) -> Result<GcPtr, GcError> {
        self.0[class].allocate(class, pool)
    }

    pub(super) fn commit_allocations(&mut self) {
        for class in &mut self.0 {
            class.commit_active();
        }
    }

    pub(super) fn sweep(
        &mut self,
        pool: Option<&PagePool>,
        reserved: Option<(GcPtr, usize)>,
    ) -> usize {
        let mut available_bytes = 0;
        self.0
            .iter_mut()
            .enumerate()
            .map(|(i, class)| {
                let slot = reserved.and_then(|(ptr, index)| (index == i).then_some(ptr));
                class.sweep(pool, &mut available_bytes, slot)
            })
            .sum()
    }

    pub(super) fn clear_marks(&mut self) {
        for class in &mut self.0 {
            for page in &mut class.pages {
                page.header_mut().marked = [0; WORDS];
            }
        }
    }

    pub(super) fn release(&mut self, class: usize, ptr: GcPtr) {
        self.0[class].release(ptr);
    }
}
