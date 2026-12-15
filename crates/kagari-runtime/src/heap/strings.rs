#[cfg(feature = "jit-dump")]
use crate::jit_metrics;
use std::{
    borrow::Borrow,
    collections::HashSet,
    hash::{Hash, Hasher},
    sync::Arc,
};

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
        if std::mem::take(&mut self.fail_object_allocation) {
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

#[derive(Debug)]
struct ImmutableString {
    block: Block,
}

// SAFETY: the builder completed the allocation before it was shared. No heap
// owns this block or can sweep it, and marking never writes to immortal leaves.
unsafe impl Sync for ImmutableString {}

#[derive(Debug, Clone)]
pub(crate) struct Literal(Arc<ImmutableString>);

impl Literal {
    /// The slot is valid only while the allocation remains leased by an image
    /// or its installation's literal pool. The slot itself is not an owner.
    pub(crate) fn slot(&self) -> GcSlot {
        GcSlot::from_ptr(self.0.block.object_ptr())
    }

    fn text(&self) -> &str {
        // SAFETY: the Arc owns the immutable, initialized block for this borrow.
        unsafe { self.0.block.object_ptr().string() }.expect("literal string block")
    }
}

impl Borrow<str> for Literal {
    fn borrow(&self) -> &str {
        self.text()
    }
}

impl PartialEq for Literal {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.text() == other.text()
    }
}

impl Eq for Literal {}

impl Hash for Literal {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.text().hash(state);
    }
}

/// Each successor inherits leases for every literal in its base, even when
/// the successor code no longer mentions them. Only new literals copy the set;
/// staging cannot mutate the published pool or pin a retired code image.
#[derive(Debug, Clone, Default)]
pub(crate) struct StringLiteralPool(Arc<HashSet<Literal>>);

impl StringLiteralPool {
    pub(crate) fn intern(&mut self, text: &str) -> Result<Literal, GcError> {
        if let Some(value) = self.0.get(text) {
            return Ok(value.clone());
        }
        let len = u32::try_from(text.len()).map_err(|_| GcError::LayoutOverflow)?;
        let mut builder = StringBuilder::new(len)?;
        builder.push(text);
        let literal = Literal(Arc::new(ImmutableString {
            block: builder.finish(true),
        }));
        let pool = Arc::make_mut(&mut self.0);
        pool.try_reserve(1)
            .map_err(|_| GcError::AllocationFailure)?;
        pool.insert(literal.clone());
        Ok(literal)
    }
}
