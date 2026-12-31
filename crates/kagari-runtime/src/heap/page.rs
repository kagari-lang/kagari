//! Page geometry, bitmap allocation, and bounded page recycling.

#[cfg(any(test, feature = "gc-stress"))]
use super::verify::Inventory;
#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use kagari_exec::jit::{BitmapSlot, JitBanks};
use std::{alloc::Layout, mem::offset_of, ops::Range, ptr};

use crate::heap::{
    GcSlot,
    storage::{Block, GcPtr, arrays::CARD_SLOTS},
};

use super::{GcError, GcHeap, collection::Collection};

pub(super) const PAGE_BYTES: usize = 4096;
pub(super) const DATA_OFFSET: usize = 128;
// Admission and slot addressing share this table across codegen units.
pub(super) static SLOT_SIZES: [usize; 7] = [16, 32, 48, 64, 128, 256, 512];
// The JIT indexes only the generic prefix. Every class, including the
// string-only suffix, participates in the same page and spare budgets.
const STRING_SIZES: [usize; 4] = [12, 20, 24, 28];
static STRIDES: [usize; SLOT_SIZES.len() + STRING_SIZES.len()] = {
    let mut sizes = [0; SLOT_SIZES.len() + STRING_SIZES.len()];
    let (generic, strings) = sizes.split_at_mut(SLOT_SIZES.len());
    generic.copy_from_slice(&SLOT_SIZES);
    strings.copy_from_slice(&STRING_SIZES);
    sizes
};
const ALIGN: usize = 16;
const WORDS: usize = 4;
const MASK_BITS: usize = u64::BITS as usize;
const PAGE_LAYOUT: Layout = match Layout::from_size_align(PAGE_BYTES, PAGE_BYTES) {
    Ok(layout) => layout,
    Err(_) => panic!("invalid GC page layout"),
};

// A 12-byte slot runs out of bitmap bits before it runs out of data.
const fn slot_count(stride: usize) -> usize {
    if stride == 12 {
        256
    } else {
        (PAGE_BYTES - DATA_OFFSET) / stride
    }
}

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
    assert!(DATA_OFFSET.is_multiple_of(4));
    let mut class = 0;
    while class < STRIDES.len() {
        let stride = STRIDES[class];
        assert!(stride.is_multiple_of(4));
        assert!(class >= SLOT_SIZES.len() || stride.is_multiple_of(ALIGN));
        assert!(slot_count(stride) <= WORDS * MASK_BITS);
        assert!(DATA_OFFSET + slot_count(stride) * stride <= PAGE_BYTES);
        class += 1;
    }
};

impl PageHeader {
    fn new(class: usize) -> Self {
        let slot_size = STRIDES[class];
        Self {
            occupied: [0; WORDS],
            marked: [0; WORDS],
            old: [0; WORDS],
            slot_size: slot_size as u16,
            slot_count: slot_count(slot_size) as u16,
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
        let bits = &mut self.marked[word];
        if *bits & mask != 0 {
            return false;
        }
        *bits |= mask;
        true
    }

    pub(super) fn is_marked(&self, addr_offset: usize) -> bool {
        let (word, mask) = self.slot_bit(addr_offset);
        self.marked[word] & mask != 0
    }
}

struct Page {
    block: Block,
    // First word with space, or WORDS for a full page.
    word: usize,
}

impl Page {
    fn new(class: usize) -> Result<Self, GcError> {
        let block = Block::new(PAGE_LAYOUT)?;
        // SAFETY: PAGE_LAYOUT provides exclusive storage aligned for the header.
        unsafe {
            block
                .base()
                .cast::<PageHeader>()
                .write(PageHeader::new(class))
        };
        Ok(Self { block, word: 0 })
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

    fn is_full(&self) -> bool {
        self.word == WORDS
    }

    // Return reclaimed charge and full-sweep spare credit. None means vacant.
    fn sweep(&mut self, collection: Collection, marking: bool) -> (usize, Option<usize>) {
        let header = self.header();
        let stride = usize::from(header.slot_size);
        let mut keep = header.marked;
        let mut credit = 0;
        for (word, bits) in keep.iter_mut().enumerate() {
            let old = header.old[word];
            let mut promoted = *bits & !old;
            if collection == Collection::Minor {
                *bits |= old;
            } else {
                credit += bits.count_ones() as usize;
            }
            while promoted != 0 {
                let slot = word * MASK_BITS + promoted.trailing_zeros() as usize;
                // SAFETY: only initialized slots were marked. Their headers
                // are disjoint from the page header.
                unsafe { self.block.slot_ptr(DATA_OFFSET + slot * stride).promote() };
                promoted &= promoted - 1;
            }
        }
        let (bytes, occupied) = self.install_survivors(keep, marking);
        (bytes, occupied.then_some(credit * stride))
    }

    // Frozen pages contain only old allocations. Their marks are the
    // final survivor bitmap.
    fn install_survivors(&mut self, keep: [u64; WORDS], marking: bool) -> (usize, bool) {
        let header = self.header_mut();
        let stride = usize::from(header.slot_size);
        header.old = keep;
        let mut released = 0;
        for (before, after) in header.occupied.into_iter().zip(keep) {
            released += (before & !after).count_ones() as usize;
        }
        header.occupied = keep;
        // A promoted object already submitted every outgoing edge to
        // this Major. Preserve its discovery bit with the old marks.
        if !marking {
            header.marked = [0; WORDS];
        }
        self.word = 0;
        let occupied = keep != [0; WORDS];
        if occupied {
            self.seek_free_word();
        }
        (released * stride, occupied)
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
    // Pages below unswept still carry the previous Major decision.
    // Only the range unswept..available can supply an allocation.
    unswept: usize,
    available: usize,
    // Only the active page and the full pages up to this boundary
    // can have received young slots since the last collection.
    touched_end: usize,
    active: ActiveWord,
}

impl Class {
    fn attach(&mut self, class: usize) -> Result<(), GcError> {
        self.pages
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)?;
        let page = Page::new(class)?;
        #[cfg(feature = "jit-dump")]
        jit_metrics::record(|c| c.pages += 1);
        self.pages.push(page);
        let last = self.pages.len() - 1;
        // Insert at the allocation boundary without displacing a
        // touched full page into the clean suffix.
        self.pages.swap(self.touched_end, last);
        self.pages.swap(self.available, self.touched_end);
        self.touched_end += 1;
        self.available += 1;
        self.activate();
        Ok(())
    }

    fn activate(&mut self) {
        self.active = if self.available == self.unswept {
            ActiveWord::default()
        } else {
            // Generated code can consume slots without another Rust call.
            self.pages[self.available - 1].active_word()
        };
    }

    fn slot(&self, class: usize) -> Option<GcPtr> {
        let word = &self.active;
        let base = word.base?;
        debug_assert_ne!(word.free, 0);
        debug_assert_eq!(
            usize::from(self.pages[self.available - 1].header().slot_size),
            STRIDES[class]
        );
        let bit = word.free.trailing_zeros() as usize;
        // SAFETY: the mask covers only complete slots of this class.
        // The page stays attached through the last allocation in it.
        Some(unsafe { base.word_slot(bit * STRIDES[class]) })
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

    // A new page becomes active only after exhausting the previous one.
    // When there are no swept holes, the touched range starts at the cut.
    fn touched_start(&self) -> usize {
        self.available.saturating_sub(1).max(self.unswept)
    }

    fn range(&self, collection: Collection) -> Range<usize> {
        match collection {
            Collection::Minor => self.touched_start()..self.touched_end,
            Collection::Full => 0..self.pages.len(),
        }
    }

    fn sweep(&mut self, collection: Collection, credit: &mut usize, marking: bool) -> usize {
        let Range { start, mut end } = self.range(collection);
        self.available = start;
        let mut empty = start;
        let mut released = 0;
        let mut live = 0;
        let mut index = start;
        while index < end {
            let page = &mut self.pages[index];
            // Never place a new spare ahead of untouched holes.
            let spare = start == self.unswept
                && *credit >= PAGE_BYTES
                && page.is_full()
                && (collection == Collection::Minor || live >= PAGE_BYTES);
            let (freed, bytes) = page.sweep(collection, marking);
            released += freed;
            if let Some(bytes) = bytes {
                *credit += bytes;
                live += bytes;
            } else if !spare {
                // A clean full suffix may follow this range. Move its last
                // page to the new end, not under the sweep cursor.
                end -= 1;
                self.pages.swap(index, end);
                self.pages.swap_remove(end);
                continue;
            }
            if !page.is_full() {
                self.pages.swap(index, self.available);
                if bytes.is_none() {
                    // Allocate from holes before touching an empty spare.
                    self.pages.swap(self.available, empty);
                    *credit -= PAGE_BYTES;
                    empty += 1;
                }
                self.available += 1;
            }
            index += 1;
        }
        self.touched_end = self.available;
        self.activate();
        released
    }

    fn freeze(&mut self) {
        let end = self.pages.len();
        self.unswept = end;
        self.available = end;
        self.touched_end = end;
        self.active = ActiveWord::default();
    }

    // Occupancy is published before moving the active page's owner.
    fn sweep_frozen(&mut self, count: usize) -> usize {
        let mut released = 0;
        for _ in 0..count {
            self.unswept -= 1;
            let index = self.unswept;
            let page = &mut self.pages[index];
            let (bytes, kept) = page.install_survivors(page.header().marked, false);
            released += bytes;
            if kept && !page.is_full() {
                // The new clean available page is already in position.
                continue;
            }

            // Move one clean partial page into the gap, then the active
            // page and a touched full page. Empty regions need no moves.
            self.available -= 1;
            self.touched_end -= 1;
            let start = self.touched_start();
            self.pages.swap(index, start);
            self.pages.swap(start, self.available);
            self.pages.swap(self.available, self.touched_end);
            if !kept {
                self.pages.swap_remove(self.touched_end);
            }
        }
        self.activate();
        released
    }

    // Only the last available page can have an uncommitted word.
    fn commit_active(&mut self) {
        if self.active.base.is_some() {
            self.pages[self.available - 1].commit_word(self.active.free);
        }
    }
}

#[derive(Default)]
pub(super) struct Classes([Class; STRIDES.len()]);

impl GcHeap {
    // Leaf moves and direct stores can revoke reservations below pending
    // frames. All other pacing facts remain valid until a rooted transfer.
    // Renew the raw heap projection after every borrow, even on a miss.
    #[inline]
    pub(crate) fn renew_leaf(&mut self, banks: &mut JitBanks) {
        if self.dirty.full_required {
            banks.ceiling = 0;
        }
        self.project_writable(banks);
    }

    // This is the last heap access before handing the loan to machine code.
    #[inline]
    pub(crate) fn project_writable(&mut self, banks: &mut JitBanks) {
        #[cfg(feature = "jit-dump")]
        {
            banks.projection = banks.projection.saturating_add(1);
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
    pub(super) fn census(&self, kind: Collection) -> [usize; 3] {
        let mut counts = [0; 3];
        for class in &self.0 {
            for (index, page) in class.pages.iter().enumerate() {
                let header = page.header();
                for i in 0..WORDS {
                    let young = !header.old[i];
                    let retained = if kind == Collection::Minor && index >= class.unswept {
                        header.old[i]
                    } else {
                        0
                    };
                    counts[0] += (header.marked[i] | retained).count_ones() as usize;
                    counts[1] += (header.marked[i] & young).count_ones() as usize;
                    counts[2] += (header.occupied[i] & young).count_ones() as usize;
                }
            }
        }
        counts
    }

    /// Visit only committed occupancy, before marking or after sweep.
    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn check_occupancy(
        &self,
        inventory: &mut Inventory,
        marking: bool,
    ) -> (usize, usize) {
        let mut bytes = 0;
        let mut old_bytes = 0;
        for (id, (class, stride)) in self.0.iter().zip(STRIDES).enumerate() {
            assert!(class.unswept <= class.available);
            assert!(class.available <= class.touched_end);
            assert!(class.touched_end <= class.pages.len());
            let mut active = (None, 0);
            for (index, page) in class.pages.iter().enumerate() {
                let header = page.header();
                let string_only = id >= SLOT_SIZES.len();
                inventory.check_page(stride, header.slot_size, header.slot_count, string_only);
                let frozen = index < class.unswept;
                for (mark, old) in header.marked.into_iter().zip(header.old) {
                    assert_eq!(mark & !old, 0, "young mark outside a stopped trace");
                    assert!(marking || frozen || mark == 0, "old mark on swept storage");
                }
                // Reconstruct the first free word without using the allocator's cursor.
                let mut first = WORDS;
                for (word, mut bits) in header.occupied.into_iter().enumerate() {
                    let valid = header.valid_bits(word);
                    assert_eq!(bits & !valid, 0);
                    if first == WORDS && bits != valid {
                        first = word;
                        if !frozen && index + 1 == class.available {
                            let base = page.block.base().addr() + DATA_OFFSET;
                            active = (Some(base + word * MASK_BITS * stride), valid ^ bits);
                        }
                    }
                    assert_eq!(header.old[word] & !bits, 0);
                    while bits != 0 {
                        let slot = word * MASK_BITS + bits.trailing_zeros() as usize;
                        // SAFETY: occupancy proves the slot belongs to this page.
                        let ptr = unsafe { page.block.slot_ptr(DATA_OFFSET + slot * stride) };
                        let old = header.old[word] & (1 << (slot % MASK_BITS)) != 0;
                        if !old {
                            assert!(!frozen && class.range(Collection::Minor).contains(&index));
                            assert!(
                                index + 1 >= class.available,
                                "young slot before active page"
                            );
                        }
                        // SAFETY: occupancy is published only after initialization.
                        unsafe { inventory.check_slot(ptr, stride, string_only) };
                        assert_eq!(unsafe { ptr.is_old() }, old);
                        let marked = header.marked[word] & (1 << (slot % MASK_BITS)) != 0;
                        inventory.record(ptr, old, frozen.then_some(marked));
                        bytes += stride;
                        if old {
                            old_bytes += stride;
                        }
                        bits &= bits - 1;
                    }
                }
                assert_eq!(page.word, first);
                if !frozen {
                    assert_eq!(first == WORDS, index >= class.available);
                }
            }
            assert_eq!(
                (class.active.base.map(GcPtr::addr), class.active.free),
                active
            );
        }
        (bytes, old_bytes)
    }

    #[cfg(any(feature = "jit-dump", feature = "gc-stats"))]
    pub(super) fn attached_bytes(&self) -> usize {
        self.0.iter().map(|class| class.pages.len()).sum::<usize>() * PAGE_BYTES
    }

    #[inline]
    pub(super) fn string_class(layout: Layout) -> Option<usize> {
        let size = layout.size();
        if let Some(index) = STRING_SIZES.iter().position(|&stride| stride == size) {
            return Some(SLOT_SIZES.len() + index);
        }
        Self::class_for(layout)
    }

    pub(super) fn stride(class: usize) -> usize {
        STRIDES[class]
    }

    pub(super) fn class_for(layout: Layout) -> Option<usize> {
        if layout.align() > ALIGN {
            return None;
        }
        SLOT_SIZES.iter().position(|&size| layout.size() <= size)
    }

    #[inline]
    pub(super) fn peek(&self, class: usize) -> Option<GcPtr> {
        self.0[class].slot(class)
    }

    pub(super) fn allocate(&mut self, class: usize) -> Result<GcPtr, GcError> {
        let slot = self.next_slot(class)?;
        self.consume_slot(class);
        Ok(slot)
    }

    // The next slot stays free until consumed. An unpublished string
    // can initialize it across a shared borrow, with no rollback on error.
    pub(super) fn next_slot(&mut self, class: usize) -> Result<GcPtr, GcError> {
        let pages = &mut self.0[class];
        if pages.active.base.is_none() {
            pages.attach(class)?;
        }
        Ok(pages.slot(class).expect("available page"))
    }

    pub(super) fn consume_slot(&mut self, class: usize) {
        let pages = &mut self.0[class];
        let word = &mut pages.active;
        word.free &= word.free - 1;
        if word.free == 0 {
            pages.advance();
        }
    }

    pub(super) fn commit_allocations(&mut self) {
        for class in &mut self.0 {
            class.commit_active();
        }
    }

    #[cfg(any(test, feature = "gc-stats"))]
    pub(super) fn work_pages(&self, collection: Collection) -> usize {
        self.0
            .iter()
            .map(|class| class.range(collection).len())
            .sum()
    }

    // A missing record may leave a dirty card even without a log entry.
    // Only old, marked slots survive a fresh Full with a prior write.
    pub(super) fn clear_surviving_cards(&self) -> usize {
        let mut cleared = 0;
        for (class, stride) in self.0.iter().zip(STRIDES) {
            if stride < size_of::<GcSlot>() * CARD_SLOTS {
                continue;
            }
            for page in &class.pages {
                let header = page.header();
                for word in 0..WORDS {
                    let mut survivors = header.marked[word] & header.old[word];
                    while survivors != 0 {
                        let slot = word * MASK_BITS + survivors.trailing_zeros() as usize;
                        // SAFETY: the page owns this initialized survivor.
                        cleared += unsafe {
                            page.block
                                .slot_ptr(DATA_OFFSET + slot * stride)
                                .clear_cards()
                        };
                        survivors &= survivors - 1;
                    }
                }
            }
        }
        cleared
    }

    pub(super) fn sweep(
        &mut self,
        collection: Collection,
        young_bytes: usize,
        marking: bool,
    ) -> usize {
        // Reuse at most the last young interval across all classes. Every
        // untouched spare is in a clean available prefix. Count even its
        // holes against the allowance, without visiting any of those pages.
        // Full sweep instead earns credit only from surviving small slots.
        let mut available_bytes = if collection == Collection::Minor {
            self.0.iter().fold(young_bytes, |room, class| {
                room.saturating_sub(
                    (class.touched_start() - class.unswept).saturating_mul(PAGE_BYTES),
                )
            })
        } else {
            0
        };
        self.0
            .iter_mut()
            .map(|class| class.sweep(collection, &mut available_bytes, marking))
            .sum()
    }

    // A fresh Full partitions the available prefix as [spares | holes].
    // Inspect only proven empty owners before the first live hole. The
    // active word may itself refer to the last spare.
    pub(super) fn release_spares_after_full(&mut self) {
        for class in &mut self.0 {
            debug_assert_eq!(class.unswept, 0);
            debug_assert_eq!(class.available, class.touched_end);
            let empty = class.pages[..class.available]
                .iter()
                .take_while(|page| page.header().occupied == [0; WORDS])
                .count();
            if empty != 0 {
                class.pages.drain(..empty);
                class.available -= empty;
                class.touched_end -= empty;
                class.activate();
            }
        }
    }

    pub(super) fn freeze(&mut self) {
        for class in &mut self.0 {
            class.freeze();
        }
    }

    pub(super) fn has_unswept(&self) -> bool {
        self.0.iter().any(|class| class.unswept != 0)
    }

    pub(super) fn sweep_frozen(&mut self, budget: usize) -> (usize, usize) {
        let mut reclaimed = 0;
        let mut pages = 0;
        for class in &mut self.0 {
            let count = class.unswept.min(budget - pages);
            if count != 0 {
                reclaimed += class.sweep_frozen(count);
                pages += count;
            }
        }
        (reclaimed, pages)
    }

    pub(super) fn clear_marks(&mut self, collection: Collection) {
        for class in &mut self.0 {
            let range = class.range(collection);
            for page in &mut class.pages[range] {
                page.header_mut().marked = [0; WORDS];
            }
        }
    }
}
