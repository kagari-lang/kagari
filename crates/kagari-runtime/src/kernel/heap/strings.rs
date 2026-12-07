use std::{
    borrow::Borrow,
    collections::HashSet,
    hash::{Hash, Hasher},
    sync::Arc,
};

use super::{
    GcError, GcSlot,
    storage::{Block, StringBuilder},
};

#[derive(Debug)]
struct ImmutableString {
    block: Block,
}

// SAFETY: the builder completed the allocation before it was shared. No heap
// owns this block or can sweep it, and marking never writes to immortal leaves.
unsafe impl Sync for ImmutableString {}

#[derive(Debug, Clone)]
pub(in crate::kernel) struct Literal(Arc<ImmutableString>);

impl Literal {
    /// The slot is valid only while the allocation remains leased by an image
    /// or its installation's literal pool. The slot itself is not an owner.
    pub(in crate::kernel) fn slot(&self) -> GcSlot {
        GcSlot(Some(self.0.block.object_ptr()))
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
pub(in crate::kernel) struct StringLiteralPool(Arc<HashSet<Literal>>);

impl StringLiteralPool {
    pub(in crate::kernel) fn intern(&mut self, text: &str) -> Result<Literal, GcError> {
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
