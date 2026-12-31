use std::{
    alloc::Layout,
    panic::{AssertUnwindSafe, catch_unwind},
};

use kagari_exec::heap::{IMMORTAL, LARGE};

use crate::heap::{
    GcError, GcHeap, GcSlot,
    collection::Collection,
    page::{Classes, DATA_OFFSET, PAGE_BYTES},
    storage::NativeBuilder,
};

fn build(heap: &mut GcHeap, text: &str, charge: usize, native: bool) -> Result<GcSlot, GcError> {
    let len = text.len() as u32;
    let poll = |heap: &GcHeap, bytes| {
        assert_eq!(bytes, charge);
        heap.check_allocation(bytes)
    };
    if native {
        let mut builder = NativeBuilder::new_with_poll(len, |bytes| poll(heap, bytes))?;
        assert_eq!(matches!(builder, NativeBuilder::Inline(_)), len <= 24);
        builder.push(text);
        heap.finish_native_string(builder)
    } else {
        heap.build_string(
            len,
            |heap, bytes| poll(heap, bytes),
            |_, mut out| {
                out.push(text);
                Ok(())
            },
        )
    }
}

#[test]
fn placement_and_charge_are_independent_of_quota_at_every_length() {
    for len in 0..=520 {
        let text = "x".repeat(len);
        let exact = (8 + len).next_multiple_of(4);
        for native in [false, true] {
            let page = len <= if native { 24 } else { 504 };
            let charge = if page {
                [12, 16, 20, 24, 28, 32, 48, 64, 128, 256, 512]
                    .into_iter()
                    .find(|&stride| stride >= exact.max(12) && (len != 0 || stride >= 16))
                    .unwrap()
            } else {
                exact
            };
            let mut denied = GcHeap::with_limit(charge - 1);
            assert_eq!(
                build(&mut denied, &text, charge, native),
                Err(GcError::LimitExceeded)
            );
            assert_eq!(denied.live_bytes(), 0);
            assert_eq!(denied.classes.work_pages(Collection::Full), 0);
            assert!(denied.individual.is_empty());

            for finite in [true, false] {
                let mut heap = if finite {
                    GcHeap::with_limit(charge)
                } else {
                    GcHeap::new()
                };

                let slot = build(&mut heap, &text, charge, native).unwrap();
                assert_eq!(heap.live_bytes(), charge);
                assert_eq!(heap.individual.is_empty(), page);
                if finite {
                    assert_eq!(heap.check_allocation(1), Err(GcError::LimitExceeded));
                }
                // SAFETY: keep the new leaf live until dropping its last root.
                unsafe {
                    let flags = slot.ptr().unwrap().flags();
                    assert_eq!(flags & (LARGE | IMMORTAL), if page { 0 } else { LARGE });
                    heap.minor(&[slot]).unwrap();
                    assert_eq!(heap.baseline, charge);
                    assert_eq!(heap.string(slot).unwrap(), text);
                    heap.collect(&[]).unwrap();
                }
                assert_eq!((heap.live_bytes(), heap.baseline), (0, 0));
            }
        }
    }
}

#[test]
fn aborted_short_fills_preserve_the_last_bit_and_roll_to_a_new_page() {
    for (len, stride, capacity) in [(4, 12, 256), (9, 20, 198), (13, 24, 165), (17, 28, 141)] {
        let mut heap = GcHeap::with_limit((capacity + 1) * stride);
        let text = "a".repeat(len);
        let mut roots: Vec<_> = (0..capacity - 1)
            .map(|i| build(&mut heap, &text, stride, i % 2 == 0).unwrap())
            .collect();
        let first = roots[0].ptr().unwrap().addr();
        assert_eq!(first % PAGE_BYTES, DATA_OFFSET);
        let mut abort = |unwind: bool| {
            heap.build_string(
                len as u32,
                |_, bytes| {
                    assert_eq!(bytes, stride);
                    Ok(())
                },
                |_, mut out| {
                    out.push("a");
                    assert!(!unwind, "interrupted short fill");
                    Err(GcError::InvalidSlot)
                },
            )
        };
        assert_eq!(abort(false), Err(GcError::InvalidSlot));
        assert!(catch_unwind(AssertUnwindSafe(|| abort(true))).is_err());
        assert_eq!(heap.live_bytes(), (capacity - 1) * stride);
        // The generated copy can also be cancelled after writing the
        // private tail. Neither the header, charge nor bit may commit.
        let ceiling = heap.reservation_ceiling();
        assert!(heap.try_slice(&text, ceiling, || false).is_none());
        assert_eq!(heap.live_bytes(), (capacity - 1) * stride);
        let last = build(&mut heap, &text, stride, true).unwrap();
        assert_eq!(last.ptr().unwrap().addr(), first + (capacity - 1) * stride);
        let next = build(&mut heap, &text, stride, false).unwrap();
        assert_ne!(next.ptr().unwrap().addr() / PAGE_BYTES, first / PAGE_BYTES);
        roots.extend([last, next]);
        assert_eq!(heap.classes.work_pages(Collection::Minor), 2);
        // SAFETY: every input is retained during promotion. Only the final
        // two strings are read after the full trace.
        unsafe {
            heap.minor(&roots).unwrap();
            assert_eq!(heap.baseline, (capacity + 1) * stride);
            heap.collect(&[last, next]).unwrap();
            assert_eq!(heap.string(last).unwrap(), text);
            assert_eq!(heap.string(next).unwrap(), text);
            assert_eq!(heap.baseline, 2 * stride);
        }
    }
}

#[test]
fn failed_mark_clears_short_string_bits_before_retracing_a_smaller_graph() {
    let mut heap = GcHeap::new();
    let dead = build(&mut heap, "abcd", 12, true).unwrap();
    let kept = build(&mut heap, "123456789", 20, false).unwrap();
    // SAFETY: trace both leaves before forcing failure on the non-leaf.
    // The next trace retains only one of them.
    unsafe {
        let parent = heap.alloc_struct(0, &[dead, kept], &[]).unwrap();
        heap.fail_mark_growth = true;
        assert_eq!(
            heap.minor(&[dead, kept, parent]),
            Err(GcError::AllocationFailure)
        );
        assert_eq!(heap.baseline, 0);
        assert!(!dead.ptr().unwrap().is_marked());
        assert!(!kept.ptr().unwrap().is_marked());
        heap.minor(&[kept]).unwrap();
        assert_eq!(heap.baseline, 20);
        assert_eq!(heap.string(kept), Ok("123456789"));
    }
}

#[test]
fn sparse_string_classes_trade_attached_pages_for_live_charge() {
    // Hold the six sizes simultaneously in each actor. Restrict admission
    // to the trial suffix without changing page geometry or the collector.
    for (allowed, pages, live) in [
        (&[][..], 2, 160),
        (&[20, 24][..], 4, 140),
        (&[12, 20, 24, 28][..], 6, 132),
    ] {
        let mut heaps: Vec<_> = (0..32).map(|_| GcHeap::with_limit(live)).collect();
        for heap in &mut heaps {
            let roots = [4, 8, 12, 16, 20, 24].map(|len| {
                let layout = Layout::from_size_align(8 + len, 4).unwrap();
                let class = if allowed.contains(&layout.size()) {
                    Classes::string_class(layout)
                } else {
                    Classes::class_for(layout)
                }
                .unwrap();
                let text = "x".repeat(len);
                heap.fill_page_string(len as u32, class, |_, mut out| {
                    out.push(&text);
                    Ok::<_, GcError>(())
                })
                .unwrap()
            });
            // SAFETY: each actor traces exactly its own six leaves.
            unsafe { heap.collect(&roots).unwrap() };
            assert_eq!(heap.live_bytes(), live);
            assert_eq!(heap.classes.work_pages(Collection::Full), pages);
            assert_eq!(heap.check_allocation(1), Err(GcError::LimitExceeded));
        }
        for heap in &mut heaps {
            // SAFETY: all actor roots have been released.
            unsafe { heap.collect(&[]).unwrap() };
            assert_eq!(heap.classes.work_pages(Collection::Full), 0);
        }
    }
}

#[test]
fn literal_adoption_keeps_its_allowance_when_young_survival_rises() {
    let mut heap = GcHeap::new();
    heap.set_young_budget(16);
    let leaf = heap.alloc_leaf(0, &[7]).unwrap();
    // SAFETY: retain the only allocation for this interval.
    unsafe { heap.minor(&[leaf]).unwrap() };
    assert_eq!(heap.young_threshold(), 48);
    heap.literals.growth = 2 * 1024 * 1024 + 15;
    assert!(!heap.literal_collection_due());
    heap.literals.growth += 1;
    assert!(heap.literal_collection_due());
}
