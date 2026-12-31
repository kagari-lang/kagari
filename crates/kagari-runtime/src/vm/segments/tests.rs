use std::{
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    ptr,
    sync::Arc,
};

use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{native::NativeCodeOwner, native_call::JIT_STATUS_INVALID_RUNTIME},
    jit::{
        JitEntry, JitImage, JitVmCtx,
        origins::{Function, Part, ReturnSite, StackMap, Transition},
    },
};

use super::*;
use crate::{
    code::tests::{
        calling_product, i32_constant, patch, projection::link_projected, verify, wire_draft,
    },
    heap::GcSlot,
    vm::{Execution, RuntimeLimits, TAIL_ELIDED_BIT, Vm},
};

const ENTRY: usize = 104;
const CORE: usize = 204;
const CHILD: usize = 304;
const PRIVATE: usize = 404;
const ADAPTER: usize = 504;
const ENTRY_PRIVATE: usize = 604;
const WORKER: usize = 704;
const REBOUND: usize = 804;
const RUNS: usize = 844;
const STOP: usize = 900;

#[derive(Debug)]
struct Code;

impl NativeCodeOwner for Code {}

unsafe extern "C" fn unused(_: *mut JitVmCtx, _: *const u64, _: *mut u64) -> i32 {
    JIT_STATUS_INVALID_RUNTIME
}

fn image() -> JitImage {
    let functions = [
        (ENTRY, Part::Entry, 0, Transition::Call(0)),
        (CORE, Part::Core, 0, Transition::Call(0)),
        (CHILD, Part::Core, 1, Transition::Effect(2)),
        (PRIVATE, Part::Core, 0, Transition::Private(0)),
        (ADAPTER, Part::Adapter, 0, Transition::Adapter),
        (ENTRY_PRIVATE, Part::Entry, 0, Transition::Private(0)),
        (WORKER, Part::Worker, 0, Transition::Private(0)),
        (RUNS, Part::Core, 0, Transition::Private(0)),
        (REBOUND, Part::Core, 0, Transition::Effect(2)),
    ]
    .into_iter()
    .map(|(pc, part, body, transition)| Function {
        start: pc - 4,
        bytes: 4,
        body,
        runtime_body: body,
        part,
        returns: Box::new([ReturnSite {
            offset: 4,
            transition,
            map: if matches!(transition, Transition::Private(_)) {
                StackMap::encode(if pc == RUNS { &[0, 8, 24] } else { &[0] }, &mut Vec::new())
                    .unwrap()
            } else {
                StackMap::EMPTY
            },
        }]),
        frame_span: 48,
        tail_slot: (part != Part::Adapter).then_some(40),
        wide_roots: Box::default(),
        faults: Box::default(),
        positions: Box::default(),
    })
    .collect();
    // SAFETY: these disjoint synthetic PC ranges describe only the records
    // below. The image is used for reverse lookup and never installed in a VM.
    unsafe {
        let entries = (0..2)
            .map(|_| Some(JitEntry::new(unused, 16384, 16)))
            .collect();
        JitImage::new(entries, Arc::new(Code)).with_functions(functions)
    }
}

#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Record {
    root: GcSlot,
    extra: [GcSlot; 4],
    tail: u64,
    parent: usize,
    pc: usize,
}

fn records(pcs: &[usize]) -> Vec<Record> {
    let mut records = vec![
        Record {
            root: GcSlot::NULL,
            extra: [GcSlot::NULL; 4],
            tail: 0,
            parent: usize::MAX,
            pc: STOP
        };
        pcs.len()
    ];
    for i in 1..pcs.len() {
        records[i - 1].parent = ptr::addr_of_mut!(records[i].parent).expose_provenance();
        records[i - 1].pc = pcs[i];
    }
    records
}

fn linked<T>(
    e: &mut Execution<'_>,
    image: &JitImage,
    records: &mut [Record],
    run: impl FnOnce(&mut Execution<'_>, usize, usize) -> T,
) -> T {
    let low = records.as_mut_ptr().expose_provenance();
    let high = low + size_of_val(records);
    let mut segment = NativeSegment::new(e.scratch, image, low, high);
    // SAFETY: synchronous, stable stack local. Even a failing test unlinks
    // before unwinding through the VM's Scratch cleanup.
    unsafe { segment.push(e.scratch) };
    let result = catch_unwind(AssertUnwindSafe(|| run(e, high - 16, low + 48)));
    // SAFETY: nested links are already gone and the records still live.
    unsafe { segment.pop(e.scratch) };
    result.unwrap_or_else(|panic| resume_unwind(panic))
}

fn execute(run: impl FnOnce(&mut Execution<'_>, &JitImage)) {
    let cancel = CancellationToken::default();
    let linked = link_projected(verify(calling_product(i32_constant(7), false)), &cancel).unwrap();
    let entry = linked.revision.entry().unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    vm.with_execution([0, 1], &cancel, |e| {
        e.enter(entry, &[]).unwrap();
        run(e, &image());
        assert!(e.scratch.segments.is_empty());
    });
}

#[test]
fn only_the_entry_or_the_adapters_own_core_is_ingress() {
    execute(|e, image| {
        for (pcs, expected) in [
            (&[ENTRY][..], (true, 0)),
            (&[CORE, ADAPTER], (true, 0)),
            (&[CORE, ENTRY_PRIVATE], (false, 0)),
            (&[CORE, PRIVATE, ADAPTER], (false, 0)),
            (&[CHILD, PRIVATE, ADAPTER], (false, 1)),
        ] {
            linked(e, image, &mut records(pcs), |e, entry, exit| {
                // SAFETY: the exact FP and home records are live in linked.
                let site = unsafe {
                    e.scratch.suspend_segment(
                        entry,
                        STOP,
                        exit,
                        pcs[0],
                        if pcs[0] == CHILD {
                            Transition::Effect(2)
                        } else {
                            Transition::Call(0)
                        },
                    )
                };
                let (site, _stop) = site.unwrap();
                assert_eq!(
                    site.descendant,
                    (!expected.0).then(|| BodyIndex::new(expected.1))
                );
                assert_eq!(site.word, if pcs[0] == CHILD { 2 } else { 0 });
                assert!(!site.tail);
                drop(_stop);
                assert_eq!(
                    e.scratch.segments.visit(&mut |_| Ok(())),
                    Err(GcError::InvalidSlot)
                );
                for mismatch in [Transition::Call(2), Transition::Effect(0)] {
                    // SAFETY: same live stack, but the request disagrees with the site.
                    let result = unsafe {
                        e.scratch
                            .suspend_segment(entry, STOP, exit, pcs[0], mismatch)
                    };
                    assert!(matches!(result, Err(Fault::InvalidEntry)));
                }
            });
        }
    });
}

#[test]
fn suspension_checks_both_ends_and_one_link_but_defers_deeper_failures() {
    execute(|e, image| {
        let mut stack = records(&[CHILD, PRIVATE, PRIVATE, ADAPTER]);
        stack[1].parent = stack[0].parent; // cycle above the immediate caller
        linked(e, image, &mut stack, |e, entry, exit| {
            for (top, stop, fp, pc) in [
                (entry, STOP + 1, exit, CHILD),
                (entry + 16, STOP, exit, CHILD),
                (usize::MAX - 15, STOP, exit, CHILD),
                (entry, STOP, exit - 16, CHILD), // map below low
                (entry, STOP, exit + 8, CHILD),
                (entry, STOP, exit, CHILD - 1),
                (entry, STOP, exit, PRIVATE),
                (entry, STOP, exit, ENTRY),
            ] {
                // SAFETY: malformed coordinates are rejected before access;
                // all in-range words are initialized by records().
                let stop = unsafe {
                    e.scratch
                        .suspend_segment(top, stop, fp, pc, Transition::Effect(2))
                };
                assert!(matches!(stop, Err(Fault::InvalidEntry)));
            }
            // SAFETY: only the older caller's link is invalid.
            let _stop = unsafe {
                e.scratch
                    .suspend_segment(entry, STOP, exit, CHILD, Transition::Effect(2))
            }
            .unwrap();
            assert_eq!(
                e.scratch.segments.visit(&mut |_| Ok(())),
                Err(GcError::InvalidSlot)
            );
            assert!(matches!(e.capture_backtrace(), Err(Fault::InvalidEntry)));
        });
        for parent in [0, 16, usize::MAX] {
            let mut stack = records(&[CHILD, PRIVATE, ADAPTER]);
            let fp = ptr::addr_of!(stack[0].parent).addr();
            stack[0].parent = fp.saturating_add(parent);
            linked(e, image, &mut stack, |e, entry, exit| {
                // SAFETY: the bad link must be rejected before it can be
                // followed: cycle, overlapping homes, or outside this segment.
                let stop = unsafe {
                    e.scratch
                        .suspend_segment(entry, STOP, exit, CHILD, Transition::Effect(2))
                };
                assert!(matches!(stop, Err(Fault::InvalidEntry)));
            });
        }
        for pc in [ADAPTER, CORE, PRIVATE, ENTRY_PRIVATE + 1] {
            linked(e, image, &mut records(&[CHILD, pc]), |e, entry, exit| {
                // SAFETY: only the caller's site/part or body is mismatched.
                let stop = unsafe {
                    e.scratch
                        .suspend_segment(entry, STOP, exit, CHILD, Transition::Effect(2))
                };
                assert!(matches!(stop, Err(Fault::InvalidEntry)));
            });
        }
    });
}

#[test]
fn nested_roots_replay_exact_homes_and_merge_with_real_vm_suffixes() {
    execute(|e, image| {
        let outer = e.heap.alloc_leaf(0, &[11]).unwrap();
        let inner = e.heap.alloc_leaf(0, &[22]).unwrap();
        let live = e.heap.live_bytes();
        let dead = e.heap.alloc_leaf(0, &[33]).unwrap();
        let mut a = records(&[CHILD, WORKER, PRIVATE, ADAPTER]);
        a[0].root = dead; // youngest roots already transferred to Scratch
        a[0].tail = 1;
        a[1].root = GcSlot::inline_enum(7, Some(9)).unwrap();
        a[2].root = outer;
        let expected = [a[1].root, outer];
        let saved = e.scratch.frames[0];
        linked(e, image, &mut a, |e, entry, exit| {
            // SAFETY: all mapped words remain initialized through both stops.
            let (site, stop) = unsafe {
                e.scratch
                    .suspend_segment(entry, STOP, exit, CHILD, Transition::Effect(2))
            }
            .unwrap();
            assert!(site.tail);
            e.scratch.frames[0].body = BodyIndex::new(1);
            e.with_native_suffix(|e| {
                e.enter_body(BodyIndex::new(1), None, None, None, &[])?;
                e.advance(4);
                e.enter_body(BodyIndex::new(0), None, None, None, &[])?;
                e.scratch.frames[2].destination |= TAIL_ELIDED_BIT;
                let mut b = records(&[CORE, ENTRY_PRIVATE]);
                b[1].root = inner;
                let address = ptr::addr_of!(b[1].root).addr();
                linked(e, image, &mut b, |e, entry, exit| {
                    // SAFETY: the outer stop survives the entire nested drive.
                    let _stop = unsafe {
                        e.scratch
                            .suspend_segment(entry, STOP, exit, CORE, Transition::Call(0))
                    }
                    .unwrap();
                    e.enter_body(BodyIndex::new(1), None, None, None, &[])
                        .unwrap();
                    e.scratch
                        .reserve_chain([512, 512], 512, 32, e.limits)
                        .unwrap();
                    let (roots, _) = e.scratch.roots_and_scalars(&e.image.code);
                    let roots = roots.prepare();
                    assert_eq!(
                        roots.visit(&mut |slots| {
                            if slots.is_empty() {
                                return Ok(());
                            }
                            assert_eq!(slots.as_ptr().addr(), address);
                            Err(GcError::AllocationFailure)
                        }),
                        Err(GcError::AllocationFailure)
                    );
                    let mut all = Vec::new();
                    roots
                        .visit(&mut |slots| {
                            all.extend_from_slice(slots);
                            Ok(())
                        })
                        .unwrap();
                    assert_eq!(all, [inner, expected[0], outer]);
                    drop(roots);
                    e.heap.collect_after_next_allocation();
                    e.heap.alloc_leaf(0, &[44]).unwrap();
                    // SAFETY: only the two older mapped homes own these leaves.
                    unsafe { e.poll_heap(0) }.unwrap();
                    assert_eq!(e.heap.live_bytes(), live);
                    let trace = e.capture_backtrace().unwrap();
                    let frames = trace.resolve();
                    assert_eq!(trace.omitted_frames, 0);
                    assert_eq!(frames.len(), 6);
                    for (f, (body, word, tail)) in frames.iter().zip([
                        (1, 0, false),
                        (0, 0, false),
                        (0, 0, true),
                        (1, 4, false),
                        (1, 2, true),
                        (0, 0, false),
                    ]) {
                        let expected = e.image.code.body(BodyIndex::new(body)).unwrap();
                        assert!(Arc::ptr_eq(&f.function, &expected.symbols.function));
                        assert_eq!((f.pc, f.tail_calls_elided), (word, tail));
                    }
                });
                Ok(())
            })
            .unwrap();
            let mut remaining = Vec::new();
            e.scratch
                .segments
                .visit(&mut |run| {
                    remaining.extend_from_slice(run);
                    Ok(())
                })
                .unwrap();
            assert_eq!(remaining, expected);
            e.scratch.frames[0] = saved;
            drop(stop);
            // SAFETY: the same adapter now calls out from the ingress core.
            // The private child and worker must vanish from the next replay.
            let core = entry - size_of::<Record>();
            let site = unsafe {
                e.scratch
                    .suspend_segment(entry, STOP, core, CORE, Transition::Call(0))
            };
            let (site, _stop) = site.unwrap();
            assert_eq!((site.descendant, site.word, site.tail), (None, 0, false));
            e.scratch
                .segments
                .visit(&mut |_| panic!("stale home"))
                .unwrap();
            assert_eq!(e.capture_backtrace().unwrap().resolve().len(), 1);
        });
        // SAFETY: neither link remains, so both leaves are now garbage.
        unsafe { e.heap.collect(&[]) }.unwrap();
        assert_eq!(e.heap.live_bytes(), 0);
    });
}

#[test]
fn bounded_trace_counts_script_frames_not_adapters_or_projected_ingresses() {
    execute(|e, image| {
        e.enter_body(BodyIndex::new(0), None, None, None, &[])
            .unwrap();
        let mut pcs = vec![PRIVATE; 131];
        pcs[0] = CORE;
        pcs.push(ADAPTER);
        let mut stack = records(&pcs);
        stack[127].tail = 1;
        let trace = linked(e, image, &mut stack, |e, entry, exit| {
            // SAFETY: all physical callers have initialized maps and links.
            let _stop = unsafe {
                e.scratch
                    .suspend_segment(entry, STOP, exit, CORE, Transition::Call(0))
            }
            .unwrap();
            e.capture_backtrace().unwrap()
        });
        assert_eq!(trace.resolve().len(), 128);
        assert!(trace.resolve()[127].tail_calls_elided);
        assert_eq!(trace.omitted_frames, 4);
    });
}

#[test]
fn projected_descendant_and_retained_ingress_resolve_recycled_addresses_independently() {
    let cancel = CancellationToken::default();
    let first = link_projected(verify(calling_product(i32_constant(0), false)), &cancel).unwrap();
    let old = first.revision.code.resolved(BodyIndex::new(0)).capture();
    let draft = patch::bodies(&first, wire_draft(calling_product(i32_constant(1), true)));
    let next = patch::prepare(&first, &draft, &cancel).unwrap();
    let mut vm = Vm::dedicated(next.next.revision, RuntimeLimits::default());
    vm.with_execution([0, 1], &cancel, |e| {
        e.enter_body(old.body.local(), None, Some(old), None, &[])
            .unwrap();
        let mut stack = records(&[REBOUND, PRIVATE, ADAPTER]);
        let trace = linked(e, &image(), &mut stack, |e, entry, exit| {
            // SAFETY: both definitions use address zero in distinct leases.
            let _stop = unsafe {
                e.scratch
                    .suspend_segment(entry, STOP, exit, REBOUND, Transition::Effect(2))
            }
            .unwrap();
            e.scratch.frames[0].image = 0;
            e.capture_backtrace().unwrap()
        });
        let [child, parent] = trace.resolve() else {
            panic!("{trace:?}")
        };
        assert_eq!((child.image_id, child.pc), (e.image.image_id(), 2));
        assert_eq!((parent.image_id, parent.pc), (first.revision.image_id(), 0));
        assert_ne!(child.function, parent.function);
    });
}

#[test]
fn root_runs_borrow_adjacent_slots_and_exclude_the_gap() {
    execute(|e, image| {
        let mut stack = records(&[CHILD, RUNS, ADAPTER]);
        let first = ptr::addr_of!(stack[1].root).addr();
        let third = ptr::addr_of!(stack[1].extra[2]).addr();
        linked(e, image, &mut stack, |e, entry, exit| {
            // SAFETY: the synthetic records initialize all six frame words.
            let (_, guard) = unsafe {
                e.scratch
                    .suspend_segment(entry, STOP, exit, CHILD, Transition::Effect(2))
            }
            .unwrap();
            let mut runs = vec![];
            e.scratch
                .segments
                .visit(&mut |slots| {
                    runs.push((slots.as_ptr().addr(), slots.len()));
                    Ok(())
                })
                .unwrap();
            assert_eq!(runs, [(first, 2), (third, 1)]);
            drop(guard);
            assert_eq!(
                e.scratch.segments.visit(&mut |_| Ok(())),
                Err(GcError::InvalidSlot)
            );
        });
    });
}

#[test]
fn wide_pool_root_runs_borrow_high_frame_slots() {
    #[repr(C, align(16))]
    struct WideRecord {
        low: [GcSlot; 32],
        high: [GcSlot; 3],
        tail: u64,
        parent: usize,
        pc: usize,
    }

    #[repr(C, align(16))]
    struct FramePair {
        child: Record,
        wide: WideRecord,
        adapter: Record,
    }

    execute(|e, _| {
        let mut wide_roots = Vec::new();
        let wide_map = StackMap::encode(&[0, 32 * 8, 33 * 8, 34 * 8], &mut wide_roots).unwrap();
        assert_eq!(wide_roots, [4, 0, 32 * 8, 33 * 8, 34 * 8]);
        let functions = vec![
            Function {
                start: CHILD - 4,
                bytes: 4,
                body: 1,
                runtime_body: 1,
                part: Part::Core,
                returns: Box::new([ReturnSite {
                    offset: 4,
                    transition: Transition::Effect(2),
                    map: StackMap::EMPTY,
                }]),
                frame_span: 48,
                tail_slot: Some(40),
                wide_roots: Box::default(),
                faults: Box::default(),
                positions: Box::default(),
            },
            Function {
                start: RUNS - 4,
                bytes: 4,
                body: 0,
                runtime_body: 0,
                part: Part::Core,
                returns: Box::new([ReturnSite {
                    offset: 4,
                    transition: Transition::Private(0),
                    map: wide_map,
                }]),
                frame_span: 36 * 8,
                tail_slot: Some(35 * 8),
                wide_roots: wide_roots.into_boxed_slice(),
                faults: Box::default(),
                positions: Box::default(),
            },
            Function {
                start: ADAPTER - 4,
                bytes: 4,
                body: 0,
                runtime_body: 0,
                part: Part::Adapter,
                returns: Box::new([ReturnSite {
                    offset: 4,
                    transition: Transition::Adapter,
                    map: StackMap::EMPTY,
                }]),
                frame_span: 48,
                tail_slot: None,
                wide_roots: Box::default(),
                faults: Box::default(),
                positions: Box::default(),
            },
        ];
        // SAFETY: disjoint synthetic ranges covering only the local FramePair below.
        let image = unsafe {
            let entries = (0..2)
                .map(|_| Some(JitEntry::new(unused, 16384, 16)))
                .collect();
            JitImage::new(entries, Arc::new(Code)).with_functions(functions)
        };
        let mut pair = FramePair {
            child: Record {
                root: GcSlot::NULL,
                extra: [GcSlot::NULL; 4],
                tail: 0,
                parent: usize::MAX,
                pc: STOP,
            },
            wide: WideRecord {
                low: [GcSlot::NULL; 32],
                high: [GcSlot::NULL; 3],
                tail: 1,
                parent: usize::MAX,
                pc: STOP,
            },
            adapter: Record {
                root: GcSlot::NULL,
                extra: [GcSlot::NULL; 4],
                tail: 0,
                parent: usize::MAX,
                pc: STOP,
            },
        };
        pair.child.parent = ptr::addr_of_mut!(pair.wide.parent).expose_provenance();
        pair.child.pc = RUNS;
        pair.wide.parent = ptr::addr_of_mut!(pair.adapter.parent).expose_provenance();
        pair.wide.pc = ADAPTER;
        let first = ptr::addr_of!(pair.wide.low[0]).addr();
        let high = ptr::addr_of!(pair.wide.high[0]).addr();
        let low_bound = ptr::addr_of_mut!(pair).expose_provenance();
        let high_bound = low_bound + size_of::<FramePair>();
        let exit = ptr::addr_of_mut!(pair.child.parent).expose_provenance();
        let entry = ptr::addr_of_mut!(pair.adapter.parent).expose_provenance();
        let mut segment = NativeSegment::new(e.scratch, &image, low_bound, high_bound);
        // SAFETY: synchronous stack local unlinked before returning.
        unsafe { segment.push(e.scratch) };
        let result = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: synthetic records initialize every mapped root and tail word.
            let _guard = unsafe {
                e.scratch
                    .suspend_segment(entry, STOP, exit, CHILD, Transition::Effect(2))
            }
            .unwrap();
            let mut runs = vec![];
            e.scratch
                .segments
                .visit(&mut |slots| {
                    runs.push((slots.as_ptr().addr(), slots.len()));
                    Ok(())
                })
                .unwrap();
            assert_eq!(runs, [(first, 1), (high, 3)]);
            let mut seen = vec![];
            e.scratch
                .segments
                .iter()
                .next()
                .unwrap()
                .visit_scripts(|_, body, word, tail| {
                    seen.push((body.index(), word, tail));
                    Some(())
                })
                .unwrap();
            assert_eq!(seen, [(1, 2, false), (0, 0, true)]);
        }));
        // SAFETY: matching unlink for the push above.
        unsafe { segment.pop(e.scratch) };
        if let Err(payload) = result {
            resume_unwind(payload);
        }
    });
}
