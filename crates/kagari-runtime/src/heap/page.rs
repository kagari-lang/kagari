//! Page geometry, bitmap allocation, and bounded page recycling.

#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::{
    alloc::Layout,
    sync::{Arc, Mutex},
};

use crate::heap::storage::{Block, GcPtr};

use super::GcError;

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
    slot_size: u16,
    slot_count: u16,
}

const _: () = {
    assert!(size_of::<PageHeader>() == DATA_OFFSET);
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
    // The current free word owns occupancy until it fills, the class
    // changes active page or marking starts. WORDS means a full page.
    word: usize,
    free: u64,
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
        let mut page = Self {
            block,
            word: 0,
            free: 0,
        };
        page.seek_free_word();
        page
    }

    fn header(&self) -> &PageHeader {
        // SAFETY: this block contains an initialized header at its aligned base.
        unsafe { &*self.block.base().cast() }
    }

    fn header_mut(&mut self) -> &mut PageHeader {
        // SAFETY: exclusive Page access during allocation or sweep, not marking.
        unsafe { &mut *self.block.base().cast() }
    }

    fn take_bit(&mut self, stride: usize) -> GcPtr {
        let word = self.word;
        debug_assert!(word < WORDS && self.free != 0);
        debug_assert_eq!(stride, usize::from(self.header().slot_size));
        let bit = self.free.trailing_zeros() as usize;
        self.free &= self.free - 1;
        let index = word * MASK_BITS + bit;
        // SAFETY: the owning class supplies its stride. The free bits
        // cover only complete slots of this class within the page.
        unsafe { self.block.slot_ptr(DATA_OFFSET + index * stride) }
    }

    fn commit_word(&mut self) {
        let (word, free) = (self.word, self.free);
        let header = self.header_mut();
        // The active word is exact, including holes from the last sweep.
        let occupied = header.valid_bits(word) & !free;
        debug_assert_eq!(header.occupied[word] & !occupied, 0);
        header.occupied[word] = occupied;
    }

    fn seek_free_word(&mut self) {
        while self.word < WORDS {
            let header = self.header();
            self.free = header.valid_bits(self.word) & !header.occupied[self.word];
            if self.free != 0 {
                return;
            }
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
    fn sweep(&mut self, spare: bool) -> Option<usize> {
        let may_reuse = spare && self.is_full();
        let header = self.header_mut();
        for word in 0..WORDS {
            header.occupied[word] &= header.marked[word];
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

#[derive(Default)]
struct Class {
    pages: Vec<Page>,
    // Available pages are a prefix; allocation never scans full pages.
    available: usize,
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
        }
        Ok(self.take_slot(class))
    }

    fn take_slot(&mut self, class: usize) -> GcPtr {
        let page = &mut self.pages[self.available - 1];
        let ptr = page.take_bit(SLOT_SIZES[class]);
        if page.free == 0 {
            Self::advance(page, &mut self.available);
        }
        ptr
    }

    // Only an exhausted word can change the active page. Publish it
    // before selecting the next word or returning to the available prefix.
    #[inline(never)]
    fn advance(page: &mut Page, available: &mut usize) {
        page.commit_word();
        page.word += 1;
        page.seek_free_word();
        if page.is_full() {
            *available -= 1;
        }
    }

    fn sweep(&mut self, pool: Option<&PagePool>, available_bytes: &mut usize) -> usize {
        self.available = 0;
        let mut empty = 0;
        let mut bytes = 0;
        let mut index = 0;
        while index < self.pages.len() {
            let page = &mut self.pages[index];
            // Only recycle into a class with at least one page of live
            // demand. Back each spare by one global page of live slots.
            let Some(page_bytes) =
                page.sweep(bytes >= PAGE_BYTES && *available_bytes >= PAGE_BYTES)
            else {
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
        bytes
    }

    // Only the last available page can have an uncommitted word.
    fn commit_active(&mut self) {
        if self.available != 0 {
            self.pages[self.available - 1].commit_word();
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
    }
}

#[derive(Default)]
pub(super) struct Classes([Class; SLOT_SIZES.len()]);

impl Classes {
    #[cfg(feature = "jit-dump")]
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
        let current = &mut self.0[class];
        (current.available != 0).then(|| current.take_slot(class))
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

    pub(super) fn sweep(&mut self, pool: Option<&PagePool>) -> usize {
        let mut available_bytes = 0;
        self.0
            .iter_mut()
            .map(|class| class.sweep(pool, &mut available_bytes))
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
