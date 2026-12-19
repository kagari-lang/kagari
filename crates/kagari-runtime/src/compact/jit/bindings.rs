//! A snapshot pins the root and every reachable node. Only the path of
//! an edited binding is copied. Code owners live in the publication.

use kagari_exec::jit::{
    JitLeafBinding,
    directory::{self, DIRECT_PAGES, PAGE_SIZE, RADIX_BITS, TOP_SHIFT, WIDTH},
};
use std::{ffi::c_void, ptr, sync::Arc};

type Page = [JitLeafBinding; PAGE_SIZE];

static EMPTY: Page = [JitLeafBinding {
    function: None,
    body: 0,
    signature: 0,
}; PAGE_SIZE];

#[derive(Clone, Debug, Default)]
pub(crate) struct Bindings {
    root: Option<Arc<Node>>,
    count: usize,
    bytes: usize,
}

#[derive(Clone, Debug)]
enum Child {
    Branch(Arc<Node>),
    Page(Arc<Page>),
}

#[derive(Clone, Debug)]
struct Node {
    pointers: [*const c_void; WIDTH],
    children: [Option<Child>; WIDTH],
}

// SAFETY: each pointer is null, addresses EMPTY, or borrows a child
// stored by the matching Arc. Moving the node cannot relocate a child.
unsafe impl Send for Node {}

// SAFETY: a published node is immutable. Updating the private path
// refreshes borrowed addresses from the changed child up to the root.
unsafe impl Sync for Node {}

impl Node {
    fn new(root: bool) -> Self {
        let mut pointers = [ptr::null(); WIDTH];
        if root {
            pointers[..DIRECT_PAGES].fill(EMPTY.as_ptr().cast());
        }
        Self {
            pointers,
            children: [const { None }; WIDTH],
        }
    }

    // Only the root places low pages directly before its branch pointers.
    // The remaining levels consume one digit per step, high to low.
    fn edit(&mut self, slot: usize, shift: u32, value: Option<JitLeafBinding>, bytes: &mut usize) {
        let page = slot / PAGE_SIZE;
        let direct = shift == TOP_SHIFT && page < DIRECT_PAGES;
        let index = if direct {
            page
        } else {
            directory::branch(page, shift)
        };
        let child = &mut self.children[index];
        let pointer = &mut self.pointers[index];
        if direct || shift == 0 {
            let Child::Page(owner) = child.get_or_insert_with(|| {
                *bytes += size_of::<Page>();
                Child::Page(Arc::new(EMPTY))
            }) else {
                unreachable!("binding page expected")
            };
            let page = Arc::make_mut(owner);
            let cell = &mut page[slot % PAGE_SIZE];
            if value.is_none() {
                assert!(cell.function.is_some(), "clearing an unpublished leaf");
            }
            *cell = value.unwrap_or_default();
            if value.is_none() && page.iter().all(|cell| cell.function.is_none()) {
                *child = None;
                *bytes -= size_of::<Page>();
                *pointer = if direct {
                    EMPTY.as_ptr().cast()
                } else {
                    ptr::null()
                };
            } else {
                *pointer = page.as_ptr().cast();
            }
        } else {
            let Child::Branch(owner) = child.get_or_insert_with(|| {
                *bytes += size_of::<Node>();
                Child::Branch(Arc::new(Node::new(false)))
            }) else {
                unreachable!("binding branch expected")
            };
            let node = Arc::make_mut(owner);
            node.edit(slot, shift - RADIX_BITS, value, bytes);
            if value.is_none() && node.children.iter().all(Option::is_none) {
                *child = None;
                *bytes -= size_of::<Node>();
                *pointer = ptr::null();
            } else {
                *pointer = node.pointers.as_ptr().cast();
            }
        }
    }
}

impl Bindings {
    pub(crate) fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// Includes the caller's last empty slot. Closure tags outside
    /// this publication must miss even on a populated page.
    pub(crate) fn count(&self) -> usize {
        self.count
    }

    pub(crate) fn as_ptr(&self) -> *const *const c_void {
        self.root
            .as_ref()
            .map_or(ptr::null(), |root| root.pointers.as_ptr())
    }

    /// Count the reachable nodes and pages once per snapshot.
    pub(crate) fn table_bytes(&self) -> usize {
        self.bytes
    }

    pub(crate) fn extend(&mut self, count: usize) {
        if self.root.is_some() {
            self.count = self.count.max(count);
        }
    }

    pub(super) fn body(&self, slot: usize) -> Option<u32> {
        let mut node = self.root.as_deref()?;
        let page = slot / PAGE_SIZE;
        let mut shift = TOP_SHIFT;
        loop {
            let index = if shift == TOP_SHIFT && page < DIRECT_PAGES {
                page
            } else {
                directory::branch(page, shift)
            };
            match node.children[index].as_ref()? {
                Child::Branch(child) => {
                    node = child;
                    shift -= RADIX_BITS;
                }
                Child::Page(values) => {
                    let value = values[slot % PAGE_SIZE];
                    return value.function.map(|_| value.body);
                }
            }
        }
    }

    pub(crate) fn clear(&mut self, slot: usize) {
        let root = Arc::make_mut(self.root.as_mut().expect("installed directory"));
        root.edit(slot, TOP_SHIFT, None, &mut self.bytes);
        if root.children.iter().all(Option::is_none) {
            *self = Self::default();
        }
    }

    pub(crate) fn set(&mut self, slot: usize, count: usize, value: JitLeafBinding) {
        assert!(slot < count.saturating_sub(1) && u32::try_from(slot).is_ok());
        assert!(value.function.is_some());
        let root = self.root.get_or_insert_with(|| {
            self.bytes = size_of::<Node>();
            Arc::new(Node::new(true))
        });
        self.count = self.count.max(count);
        Arc::make_mut(root).edit(slot, TOP_SHIFT, Some(value), &mut self.bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn leaf() {}

    fn entry(table: &Bindings, slot: usize) -> JitLeafBinding {
        assert!(slot < table.count());
        // SAFETY: this snapshot pins every pointer along the native path.
        unsafe {
            let mut node = table.as_ptr();
            let page = if slot < 96 * 64 {
                *node.add(slot / 64)
            } else {
                for index in [96 + (slot >> 27), (slot >> 20) & 127, (slot >> 13) & 127] {
                    node = (*node.add(index)).cast();
                    if node.is_null() {
                        return JitLeafBinding::default();
                    }
                }
                *node.add((slot >> 6) & 127)
            };
            if page.is_null() {
                return JitLeafBinding::default();
            }
            *page.cast::<JitLeafBinding>().add(slot % 64)
        }
    }

    #[test]
    fn publication_shares_untouched_pages_and_keeps_missing_slots_readable() {
        let width = PAGE_SIZE;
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

        // SAFETY: both snapshots pin the two direct page pointers.
        unsafe {
            let old = first.as_ptr();
            let new = next.as_ptr();
            assert_eq!(*old, *new);
            assert_ne!(*old.add(1), *new.add(1));
        }
        assert_eq!(entry(&next, width - 1).body, 4);
        assert_eq!(entry(&next, width).body, 7);
        assert!(entry(&first, width + 1).function.is_none());
        assert_eq!(entry(&next, width + 1).body, 9);
        assert!(entry(&next, 2 * width).function.is_none());
    }

    #[test]
    fn later_tags_can_extend_the_directory_and_fill_a_previous_sentinel() {
        let mut first = Bindings::default();
        let export = |signature| JitLeafBinding {
            function: Some(leaf),
            body: 5,
            signature,
        };
        let low = PAGE_SIZE - 2;
        first.set(low, low + 2, export(3));
        let mut next = first.clone();
        let high = usize::from(u16::MAX) - 1;
        next.set(high, high + 2, export(7));
        next.set(low + 1, low + 3, export(9));
        assert_eq!(first.count(), low + 2);
        assert_eq!(next.count(), high + 2);
        assert!(next.table_bytes() > first.table_bytes() + size_of::<Page>());
        assert!(entry(&first, low + 1).function.is_none());
        assert!(entry(&next, 0).function.is_none());
        assert_eq!(entry(&next, low).signature, 3);
        assert_eq!(entry(&next, low + 1).signature, 9);
        assert_eq!(entry(&next, high).signature, 7);
        assert!(entry(&next, high + 1).function.is_none());
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn sparse_last_slot_retires_its_branch_after_the_last_snapshot() {
        let low = 96 * 64 - 1;
        let high = u32::MAX as usize;
        let export = |body| JitLeafBinding {
            function: Some(leaf),
            body,
            signature: 0,
        };
        let mut table = Bindings::default();
        table.set(low, low + 2, export(1));
        let small = table.clone();
        table.extend(high + 2);
        assert_eq!(table.as_ptr(), small.as_ptr());
        assert_eq!(table.table_bytes(), small.table_bytes());
        assert!(entry(&table, low + 1).function.is_none());
        assert!(entry(&table, high).function.is_none());
        table.set(high, high + 2, export(2));
        let full = table.clone();
        assert_eq!(
            full.table_bytes() - small.table_bytes(),
            3 * size_of::<Node>() + size_of::<Page>()
        );
        let Some(Child::Branch(last)) = &full.root.as_ref().unwrap().children[127] else {
            panic!("last branch missing")
        };
        let retired = Arc::downgrade(last);
        table.clear(high);
        assert_eq!(table.table_bytes(), small.table_bytes());
        assert!(entry(&table, high).function.is_none());
        assert_eq!(entry(&table, low).body, 1);
        assert_eq!(entry(&full, high).body, 2);
        assert!(retired.upgrade().is_some());
        drop(full);
        assert!(retired.upgrade().is_none());
        table.clear(low);
        assert!(table.is_empty() && table.as_ptr().is_null());
        assert_eq!((table.table_bytes(), table.count()), (0, 0));
        assert_eq!(entry(&small, low).body, 1);
    }
}
