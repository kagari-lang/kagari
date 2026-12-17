//! Immutable leaf pages for the adopted image. The publication separately
//! retains executable owners for every nonempty slot.

use kagari_exec::jit::{JIT_LEAF_PAGE_SIZE, JitLeafBinding};
use std::{ptr, sync::Arc};

type Page = [JitLeafBinding; JIT_LEAF_PAGE_SIZE];

static EMPTY: Page = [JitLeafBinding {
    function: None,
    body: 0,
    signature: 0,
}; JIT_LEAF_PAGE_SIZE];

#[derive(Clone, Debug, Default)]
pub(crate) struct Bindings(Option<Arc<Directory>>);

#[derive(Clone, Debug)]
struct Directory {
    count: usize,
    pages: Vec<Option<Arc<Page>>>,
    pointers: Vec<*const JitLeafBinding>,
    populated: usize,
}

// SAFETY: every pointer names EMPTY or the allocation owned by the matching
// Arc. Neither target moves when the directory is moved or cloned.
unsafe impl Send for Directory {}

// SAFETY: a published directory and its pages are immutable. set obtains
// exclusive ownership at both levels and refreshes the affected pointer.
unsafe impl Sync for Directory {}

impl Bindings {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// Includes the last, always empty slot. A live closure from another
    /// generation can have a tag beyond this publication's entire directory.
    pub(crate) fn count(&self) -> usize {
        self.0.as_ref().map_or(0, |d| d.count)
    }

    /// Borrow the page directory for the lifetime of this publication.
    pub(crate) fn as_ptr(&self) -> *const *const JitLeafBinding {
        self.0.as_ref().map_or(ptr::null(), |d| d.pointers.as_ptr())
    }

    /// Count the current directory and materialized page payloads once.
    pub(crate) fn table_bytes(&self) -> usize {
        self.0.as_ref().map_or(0, |d| {
            size_of::<Directory>()
                + d.pages.capacity() * size_of::<Option<Arc<Page>>>()
                + d.pointers.capacity() * size_of::<*const JitLeafBinding>()
                + d.populated * size_of::<Page>()
        })
    }

    /// Ordinary slots have a fixed bound including the missing-method
    /// sentinel. Closure tags extend the private draft only as high as
    /// the largest published tag plus its sentinel, in any batch order.
    pub(crate) fn set(&mut self, slot: usize, count: usize, value: JitLeafBinding) {
        assert!(slot < count.saturating_sub(1));
        let directory = self.0.get_or_insert_with(|| {
            let len = count.div_ceil(JIT_LEAF_PAGE_SIZE);
            Arc::new(Directory {
                count,
                pages: vec![None; len],
                pointers: vec![EMPTY.as_ptr(); len],
                populated: 0,
            })
        });
        let directory = Arc::make_mut(directory);
        if count > directory.count {
            let len = count.div_ceil(JIT_LEAF_PAGE_SIZE);
            directory.pages.resize(len, None);
            directory.pointers.resize(len, EMPTY.as_ptr());
            directory.count = count;
        }
        let index = slot / JIT_LEAF_PAGE_SIZE;
        let page = directory.pages[index].get_or_insert_with(|| {
            directory.populated += 1;
            Arc::new(EMPTY)
        });
        let page = Arc::make_mut(page);
        page[slot % JIT_LEAF_PAGE_SIZE] = value;
        directory.pointers[index] = page.as_ptr();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn leaf() {}

    #[test]
    fn publication_shares_untouched_pages_and_keeps_missing_slots_readable() {
        let width = JIT_LEAF_PAGE_SIZE;
        let count = 2 * width + 1;
        let mut first = Bindings::default();
        assert!(first.is_empty() && first.as_ptr().is_null());
        assert_eq!(first.table_bytes(), 0);
        let export = |body| JitLeafBinding {
            function: Some(leaf),
            body,
            signature: 0,
        };
        first.set(width - 1, count, export(4));
        let one = first.table_bytes();
        first.set(width, count, export(7));
        assert_eq!(first.table_bytes(), one + size_of::<Page>());

        let mut next = first.clone();
        assert_eq!(next.as_ptr(), first.as_ptr());
        next.set(width + 1, count, export(9));
        assert_eq!(next.table_bytes(), first.table_bytes());

        // SAFETY: both snapshots are live. The public ABI must span all
        // slots including the sentinel on a wholly unpopulated page.
        unsafe {
            let old = first.as_ptr();
            let new = next.as_ptr();
            assert_eq!(*old, *new);
            assert_ne!(*old.add(1), *new.add(1));
            assert_eq!((*(*new).add(width - 1)).body, 4);
            assert_eq!((**new.add(1)).body, 7);
            assert!((*(*old.add(1)).add(1)).function.is_none());
            assert_eq!((*(*new.add(1)).add(1)).body, 9);
            assert!((**new.add(2)).function.is_none());
        }
    }

    #[test]
    fn later_tags_can_extend_the_directory_and_fill_a_previous_sentinel() {
        let mut first = Bindings::default();
        let export = |signature| JitLeafBinding {
            function: Some(leaf),
            body: 5,
            signature,
        };
        let low = JIT_LEAF_PAGE_SIZE - 2;
        first.set(low, low + 2, export(3));
        let mut next = first.clone();
        let high = usize::from(u16::MAX) - 1;
        next.set(high, high + 2, export(7));
        next.set(low + 1, low + 3, export(9));
        assert_eq!(first.count(), low + 2);
        assert_eq!(next.count(), high + 2);
        assert!(next.table_bytes() > first.table_bytes() + size_of::<Page>());
        let entry = |table: &Bindings, tag: usize| {
            assert!(tag < table.count());
            // SAFETY: this snapshot pins every page through its sentinel.
            unsafe {
                let page = *table.as_ptr().add(tag / JIT_LEAF_PAGE_SIZE);
                let binding = *page.add(tag % JIT_LEAF_PAGE_SIZE);
                (binding.function.is_some(), binding.signature)
            }
        };
        assert_eq!(entry(&first, low + 1), (false, 0));
        assert_eq!(entry(&next, 0), (false, 0));
        assert_eq!(entry(&next, low), (true, 3));
        assert_eq!(entry(&next, low + 1), (true, 9));
        assert_eq!(entry(&next, high), (true, 7));
        assert_eq!(entry(&next, high + 1), (false, 0));
    }
}
