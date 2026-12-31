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
    page::Classes,
    storage::{Block, GcPtr, NativeBuilder, StringBuilder, StringOutput, StringWriter},
};

impl GcHeap {
    /// Native admission already polled before filling the private bytes.
    /// Only select a page slot after return checks and outgoing cleanup.
    #[inline(never)]
    pub(crate) fn finish_native_string(
        &mut self,
        builder: NativeBuilder,
    ) -> Result<GcSlot, GcError> {
        match builder {
            NativeBuilder::Block(block) => self.finish_string(block),
            NativeBuilder::Inline(inline) => {
                let (class, text) = inline.parts();
                let Some(class) = class else {
                    // The empty header has no exact page class.
                    assert!(text.is_empty());
                    return self.finish_string(StringBuilder::new(0)?);
                };
                self.fill_page_string(text.len() as u32, class, |_, mut out| {
                    out.push(text);
                    Ok(())
                })
            }
        }
    }

    /// Poll with the exact charge, then copy from rooted or Rust-owned text.
    /// A shared heap borrow excludes collection and allocation during the fill.
    pub(crate) fn build_string<E: From<GcError>>(
        &mut self,
        len: u32,
        poll: impl FnOnce(&mut Self, usize) -> Result<(), E>,
        fill: impl FnOnce(&Self, StringOutput<'_>) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        let class = StringWriter::layout(len)
            .ok()
            .and_then(|layout| Classes::string_class(layout, self.max_live_bytes != usize::MAX));
        let Some(class) = class else {
            let mut builder = StringBuilder::new_with_poll(len, |bytes| poll(self, bytes))?;
            fill(self, builder.output())?;
            return Ok(self.finish_string(builder)?);
        };
        poll(self, Classes::stride(class))?;
        self.fill_page_string(len, class, fill)
    }

    fn fill_page_string<E: From<GcError>>(
        &mut self,
        len: u32,
        class: usize,
        fill: impl FnOnce(&Self, StringOutput<'_>) -> Result<(), E>,
    ) -> Result<GcSlot, E> {
        let bytes = Classes::stride(class);
        self.check_quarantine()?;
        #[cfg(test)]
        if mem::take(&mut self.fail_object_allocation) {
            return Err(GcError::AllocationFailure.into());
        }
        let ptr = self.classes.next_slot(class)?;
        let mut writer = StringWriter::new(len);
        // SAFETY: the free slot has no readers. Only this callback can
        // write it, and neither error nor unwind consumes the slot.
        fill(self, unsafe { writer.output(ptr) })?;
        let live = self.admit_bytes(bytes)?;
        // SAFETY: no change to the active word since selecting this slot.
        unsafe { writer.finish_page(ptr) };
        self.classes.consume_slot(class);
        self.live_bytes = live;
        #[cfg(feature = "jit-dump")]
        jit_metrics::allocation(bytes, false);
        Ok(GcSlot::from_ptr(ptr))
    }
}

#[cfg(test)]
mod tests;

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
    // objects. Pace adoption with young pressure, outside heap quota.
    growth: usize,
}

impl GcHeap {
    pub(crate) fn literal_collection_due(&self) -> bool {
        self.literals.growth >= self.young_threshold()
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
