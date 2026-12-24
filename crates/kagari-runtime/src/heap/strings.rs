#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::{
    collections::HashMap,
    mem, ptr,
    sync::{Arc, Mutex, Weak},
};

#[cfg(any(test, feature = "gc-stress"))]
use super::storage::ShortLiteral;
use super::{
    GcError, GcHeap, GcSlot,
    page::{Classes, SLOT_SIZES},
    storage::{Block, GcPtr, StringBuilder, StringWriter},
};

impl GcHeap {
    pub(crate) fn page_string_class(&self, len: u32) -> Option<PageStringClass> {
        let layout = StringWriter::layout(len).ok()?;
        let class = Classes::class_for(layout)?;
        let bytes = SLOT_SIZES[class];
        // Keep bounded actors' existing admission at exact-layout limits.
        (self.max_live_bytes == usize::MAX || bytes == layout.size()).then_some(PageStringClass {
            index: class,
            bytes,
            len,
        })
    }

    /// The caller performs the allocation poll before starting the reservation.
    ///
    /// # Safety
    /// The fill callback must keep this heap and its reservation in place.
    pub(crate) unsafe fn build_page_string<E: From<GcError>>(
        &mut self,
        class: PageStringClass,
        fill: impl FnOnce(&mut Self, &mut PageStringWriter) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        self.check_quarantine()?;
        assert!(self.reserved_string.is_none());
        #[cfg(test)]
        if mem::take(&mut self.fail_object_allocation) {
            return Err(GcError::AllocationFailure.into());
        }
        let ptr = self.classes.allocate(class.index, self.pool.as_ref())?;
        self.reserved_string = Some((ptr, class.index));
        let reservation = StringReservation(self);
        let mut writer = PageStringWriter {
            ptr,
            writer: StringWriter::new(class.len),
        };
        fill(reservation.0, &mut writer)?;
        reservation.0.check_quarantine()?;
        let live_bytes = reservation.0.admit_bytes(class.bytes)?;
        // SAFETY: the reservation kept this slot exclusively through every poll.
        unsafe { writer.writer.finish_page(ptr) };
        reservation.0.reserved_string = None;
        reservation.0.live_bytes = live_bytes;
        #[cfg(feature = "jit-dump")]
        jit_metrics::allocation(class.bytes, false);
        Ok(GcSlot::from_ptr(ptr))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PageStringClass {
    index: usize,
    len: u32,
    pub(crate) bytes: usize,
}

struct StringReservation<'a>(&'a mut GcHeap);

impl Drop for StringReservation<'_> {
    fn drop(&mut self) {
        if let Some((ptr, class)) = self.0.reserved_string.take() {
            self.0.classes.release(class, ptr);
        }
    }
}

pub(crate) struct PageStringWriter {
    ptr: GcPtr,
    writer: StringWriter,
}

impl PageStringWriter {
    pub(crate) fn push(&mut self, text: &str) {
        // SAFETY: a fill callback only borrows the writer while its private
        // reservation is alive, and cannot access the slot through the heap.
        unsafe { self.writer.push(self.ptr, text) };
    }
}

type Interned = Mutex<HashMap<Arc<str>, Weak<ImmutableString>>>;

#[derive(Debug)]
struct ImmutableString {
    block: Block,
    pool: Weak<Interned>,
    key: Arc<str>,
}

impl Drop for ImmutableString {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.upgrade() {
            let mut entries = pool.lock().unwrap_or_else(|error| error.into_inner());
            // Another draft may already have replaced the expired weak entry.
            if entries
                .get(&self.key)
                .is_some_and(|old| ptr::eq(old.as_ptr(), self))
            {
                entries.remove(&self.key);
            }
        }
    }
}

// SAFETY: the builder completed the allocation before it was shared. No heap
// owns this block or can sweep it, and marking never writes to shared leaves.
unsafe impl Sync for ImmutableString {}

#[derive(Debug, Clone)]
pub(crate) struct Literal(Arc<ImmutableString>);

impl Literal {
    pub(crate) fn slot(&self) -> GcSlot {
        GcSlot::from_ptr(self.0.block.object_ptr())
    }
}

/// Drafts share canonical text identity, never a strong publication history.
#[derive(Debug, Clone, Default)]
pub(crate) struct StringLiteralPool(Arc<Interned>);

impl StringLiteralPool {
    #[cfg(test)]
    pub(crate) fn intern(&self, text: &str) -> Result<Literal, GcError> {
        self.link(&Arc::from(text))
    }

    pub(crate) fn link(&self, text: &Arc<str>) -> Result<Literal, GcError> {
        let mut entries = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(value) = entries.get(text).and_then(Weak::upgrade) {
            return Ok(Literal(value));
        }
        let len = u32::try_from(text.len()).map_err(|_| GcError::LayoutOverflow)?;
        let mut builder = StringBuilder::new(len)?;
        builder.push(text);
        entries
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)?;
        let literal = Arc::new(ImmutableString {
            block: builder.finish(true),
            pool: Arc::downgrade(&self.0),
            key: Arc::clone(text),
        });
        entries.insert(Arc::clone(text), Arc::downgrade(&literal));
        Ok(Literal(literal))
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, text: &str) -> bool {
        self.0.lock().unwrap().contains_key(text)
    }
}

#[derive(Default)]
pub(super) struct LoadedLiterals {
    // Weak keys make attachment once-only for each executable table.
    tables: HashMap<usize, Weak<[Literal]>>,
    leaves: HashMap<GcPtr, (Literal, bool)>,
    // Literal-only edits can grow actor backing without allocating script
    // objects. Pace adoption with the existing threshold, outside heap quota.
    growth: usize,
}

impl GcHeap {
    pub(crate) fn literal_collection_due(&self) -> bool {
        self.literals.growth >= self.next_threshold
    }

    /// Attach the table before publishing its slots to this heap. A literal
    /// that escapes the image needs an actor-owned lease across collections.
    pub(crate) fn lease_literals(&mut self, literals: &Arc<[Literal]>) -> Result<(), GcError> {
        let LoadedLiterals {
            tables,
            leaves,
            growth,
        } = &mut self.literals;
        let key = literals.as_ptr().addr();
        if tables.contains_key(&key) {
            return Ok(());
        }
        #[cfg(test)]
        if mem::take(&mut self.fail_literal_attachment) {
            return Err(GcError::AllocationFailure);
        }
        tables
            .try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)?;
        leaves
            .try_reserve(literals.len())
            .map_err(|_| GcError::AllocationFailure)?;
        *growth = growth.saturating_add(size_of_val(&**literals));
        for literal in literals.iter() {
            leaves
                .entry(literal.0.block.object_ptr())
                .or_insert_with(|| {
                    *growth = growth.saturating_add(literal.0.block.size());
                    (literal.clone(), false)
                });
        }
        tables.insert(key, Arc::downgrade(literals));
        Ok(())
    }
}

impl LoadedLiterals {
    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn check_unmarked(&self) {
        assert!(self.leaves.values().all(|(_, marked)| !*marked));
    }

    #[cfg(any(test, feature = "gc-stress"))]
    pub(super) fn owns(&self, ptr: GcPtr) -> bool {
        self.leaves
            .get(&ptr)
            .is_some_and(|(literal, _)| literal.slot() == GcSlot::from_ptr(ptr))
            || ShortLiteral::owns(ptr)
    }

    pub(super) fn clear_marks(&mut self) {
        for (_, marked) in self.leaves.values_mut() {
            *marked = false;
        }
    }

    pub(super) fn mark(&mut self, ptr: GcPtr) {
        if let Some((_, live)) = self.leaves.get_mut(&ptr) {
            *live = true;
        }
    }

    pub(super) fn sweep(&mut self) {
        // A running native frame can load from its table again after GC.
        // A retired table leaves only individually traced escaped strings.
        self.tables.retain(|_, source| {
            let Some(literals) = source.upgrade() else {
                return false;
            };
            for literal in literals.iter() {
                self.leaves
                    .get_mut(&literal.0.block.object_ptr())
                    .expect("attached literal")
                    .1 = true;
            }
            true
        });
        self.leaves.retain(|_, (_, live)| mem::take(live));
        self.growth = 0;
    }
}
