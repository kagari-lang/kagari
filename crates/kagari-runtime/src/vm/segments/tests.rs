use std::{
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    ptr,
    sync::Arc,
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::native::jit::project_image;
use kagari_exec::{
    abi::{native::NativeCodeOwner, native_call::JIT_STATUS_INVALID_RUNTIME},
    ids::FunctionRef,
    jit::{
        JitEntry, JitImage, JitVmCtx,
        origins::{Function, Part, ReturnSite, StackMap, Transition},
    },
};

use super::*;
use crate::{
    code::{
        patch::ChangedFacts,
        tests::{
            calling_product, i32_constant, patch, projection::link_projected, verify, wire_draft,
        },
    },
    compact::jit::tier::{Changes, JitCache},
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
const STOP: usize = 900;

#[derive(Debug)]
struct Code;

impl NativeCodeOwner for Code {}

unsafe extern "C" fn unused(_: *mut JitVmCtx, _: *const u64, _: *mut u64) -> i32 {
    JIT_STATUS_INVALID_RUNTIME
}

fn view() -> NativeView {
    let cancel = CancellationToken::default();
    let bodies = project_image(&verify(calling_product(i32_constant(7), false)), &cancel).unwrap();
    let functions = [
        (ENTRY, Part::Entry, 0, Transition::Call(0)),
        (CORE, Part::Core, 0, Transition::Call(0)),
        (CHILD, Part::Core, 1, Transition::Effect(2)),
        (PRIVATE, Part::Core, 0, Transition::Private(0)),
        (ADAPTER, Part::Adapter, 0, Transition::Adapter),
        (ENTRY_PRIVATE, Part::Entry, 0, Transition::Private(0)),
        (WORKER, Part::Worker, 0, Transition::Private(0)),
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
        }]),
        stack_maps: Box::new([StackMap {
            offset: 4,
            span: 16,
            roots: if matches!(transition, Transition::Private(_)) {
                Box::new([0])
            } else {
                Box::default()
            },
            tail: (part != Part::Adapter).then_some(8),
        }]),
        faults: Box::default(),
        positions: Box::default(),
    })
    .collect();
    // SAFETY: these disjoint synthetic PC ranges describe only the records
    // below. The cache is used for reverse lookup and never installed in a VM.
    let image = unsafe {
        let entries = (0..2)
            .map(|_| Some(JitEntry::new(unused, 16384, 16)))
            .collect();
        JitImage::new(entries, Arc::new(Code)).with_functions(functions)
    };
    let bindings = [0, 1].map(|i| Some(FunctionRef::new(i)));
    let changes = Changes::prepare(
        2,
        ChangedFacts::default(),
        bodies,
        (1, &[], &bindings),
        Some((image, 2)),
        &cancel,
    )
    .unwrap();
    let mut view = None;
    JitCache::initial(None, changes, &cancel)
        .unwrap()
        .refresh(&mut view);
    view.unwrap()
}

#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Record {
    root: GcSlot,
    tail: u64,
    parent: usize,
    pc: usize,
}

fn records(pcs: &[usize]) -> Vec<Record> {
    let mut records = vec![
        Record {
            root: GcSlot::NULL,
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
    view: &NativeView,
    records: &mut [Record],
    run: impl FnOnce(&mut Execution<'_>, usize, usize) -> T,
) -> T {
    let low = records.as_mut_ptr().expose_provenance();
    let high = low + size_of_val(records);
    let mut segment = NativeSegment::new(e.scratch, view, low, high);
    // SAFETY: synchronous, stable stack local. Even a failing test unlinks
    // before unwinding through the VM's Scratch cleanup.
    unsafe { segment.push(e.scratch) };
    let result = catch_unwind(AssertUnwindSafe(|| run(e, high - 16, low + 16)));
    // SAFETY: nested links are already gone and the records still live.
    unsafe { segment.pop(e.scratch) };
    result.unwrap_or_else(|panic| resume_unwind(panic))
}

fn execute(run: impl FnOnce(&mut Execution<'_>, &NativeView)) {
    let cancel = CancellationToken::default();
    let linked = link_projected(verify(calling_product(i32_constant(7), false)), &cancel).unwrap();
    let entry = linked.revision.entry().unwrap();
    let mut vm = Vm::dedicated(linked.revision, RuntimeLimits::default());
    vm.with_execution([0, 1], &cancel, |e| {
        e.enter(entry, &[]).unwrap();
        run(e, &view());
        assert!(e.scratch.segments.is_empty());
    });
}

#[test]
fn only_the_entry_or_the_adapters_own_core_is_ingress() {
    execute(|e, view| {
        for (pcs, expected) in [
            (&[ENTRY][..], (true, 0)),
            (&[CORE, ADAPTER], (true, 0)),
            (&[CORE, ENTRY_PRIVATE], (false, 0)),
            (&[CORE, PRIVATE, ADAPTER], (false, 0)),
            (&[CHILD, PRIVATE, ADAPTER], (false, 1)),
        ] {
            linked(e, view, &mut records(pcs), |e, entry, exit| {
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
    execute(|e, view| {
        let mut stack = records(&[CHILD, PRIVATE, PRIVATE, ADAPTER]);
        stack[1].parent = stack[0].parent; // cycle above the immediate caller
        linked(e, view, &mut stack, |e, entry, exit| {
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
            linked(e, view, &mut stack, |e, entry, exit| {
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
            linked(e, view, &mut records(&[CHILD, pc]), |e, entry, exit| {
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
    execute(|e, view| {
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
        linked(e, view, &mut a, |e, entry, exit| {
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
                linked(e, view, &mut b, |e, entry, exit| {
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
    execute(|e, view| {
        e.enter_body(BodyIndex::new(0), None, None, None, &[])
            .unwrap();
        let mut pcs = vec![PRIVATE; 131];
        pcs[0] = CORE;
        pcs.push(ADAPTER);
        let mut stack = records(&pcs);
        stack[127].tail = 1;
        let trace = linked(e, view, &mut stack, |e, entry, exit| {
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
        e.enter_body(old.body.local, None, Some(old), None, &[])
            .unwrap();
        let mut stack = records(&[REBOUND, PRIVATE, ADAPTER]);
        let trace = linked(e, &view(), &mut stack, |e, entry, exit| {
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
