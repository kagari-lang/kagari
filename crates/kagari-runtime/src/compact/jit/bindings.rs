//! Immutable leaf pages for the adopted image. The publication separately
//! retains executable owners for every nonempty slot.

use kagari_exec::jit::{JIT_LEAF_PAGE_SIZE, JitLeafBinding};
use std::{ptr, sync::Arc};

type Page = [JitLeafBinding; JIT_LEAF_PAGE_SIZE];

static EMPTY: Page = [JitLeafBinding {
    function: None,
    body: 0,
}; JIT_LEAF_PAGE_SIZE];

#[derive(Clone, Debug, Default)]
pub(crate) struct Bindings(Option<Arc<Directory>>);

#[derive(Clone, Debug)]
struct Directory {
    count: usize,
    pages: Box<[Option<Arc<Page>>]>,
    pointers: Box<[*const JitLeafBinding]>,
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

    /// Borrow the page directory for the lifetime of this publication.
    pub(crate) fn as_ptr(&self) -> *const *const JitLeafBinding {
        self.0.as_ref().map_or(ptr::null(), |d| d.pointers.as_ptr())
    }

    /// Count the current directory and materialized page payloads once.
    pub(crate) fn table_bytes(&self) -> usize {
        self.0.as_ref().map_or(0, |d| {
            size_of::<Directory>()
                + size_of_val(&*d.pages)
                + size_of_val(&*d.pointers)
                + d.populated * size_of::<Page>()
        })
    }

    /// Install a stable slot in a private draft. The final slot in `count`
    /// is reserved for non-script interface targets and stays empty.
    pub(crate) fn set(&mut self, slot: usize, count: usize, value: JitLeafBinding) {
        assert!(slot < count.saturating_sub(1));
        let directory = self.0.get_or_insert_with(|| {
            let len = count.div_ceil(JIT_LEAF_PAGE_SIZE);
            Arc::new(Directory {
                count,
                pages: vec![None; len].into_boxed_slice(),
                pointers: vec![EMPTY.as_ptr(); len].into_boxed_slice(),
                populated: 0,
            })
        });
        let directory = Arc::make_mut(directory);
        assert_eq!(directory.count, count);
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
}
