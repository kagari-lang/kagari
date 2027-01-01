use super::*;
use kagari_exec::{
    heap::{self, ArrayKind},
    ids::FunctionRef,
    jit::{
        Allocation, AllocationLayout, BitmapSlot, Constructor, ConstructorKind, JitClosureRow,
        JitInstruction::{Allocate, ArrayRepeat},
        REPEAT_SLOTS, RepeatSlot,
        preflight::{ENABLED, READY, Shape},
    },
    layout::storage::ArrayStorage,
    roots::{LocalRoots, Point, RootFacts, Run, Usage},
};
use std::sync::Arc;

fn constructor(kind: ConstructorKind, layout: AllocationLayout) -> JitBody {
    JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([Root(0), Root(0)]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![],
        param_count: 0,
        ref_count: 1,
        refs: tag_slots(1),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![Allocate(Box::new(Allocation {
                site: Constructor {
                    pc: 0,
                    dst: 1,
                    kind,
                    requires_host_check: false,
                    args: CallArgs::default(),
                },
                layout,
            }))],
            terminator: Return {
                pc: 1,
                value: JitSlot::Root(1),
            },
        }],
    }
}

fn repeat_body(requires_host_check: bool) -> JitBody {
    let item = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([Scalar(0), Root(0), Root(1)]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![U64],
        param_count: 1,
        ref_count: 1,
        refs: Box::new([
            SlotType::Value(item.clone()),
            SlotType::Value(Ty::array(Box::new(item))),
        ]),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![ArrayRepeat {
                pc: 7,
                storage: ArrayStorage::plain(ArrayKind::Ref),
                requires_host_check,
                dst: 2,
                value: JitSlot::Root(1),
                count: 0,
            }],
            terminator: Return {
                pc: 8,
                value: JitSlot::Root(2),
            },
        }],
    }
}

#[test]
fn repeat_ref_checks_host_exclusion_only_without_a_storage_proof() {
    #[repr(C)]
    #[derive(Default)]
    struct Trace {
        banks: JitBanks,
        calls: usize,
        input: Option<(*mut c_void, u64)>,
        effect: Option<usize>,
    }

    unsafe extern "C" fn repeat(runtime: *mut c_void, value: *mut c_void, count: u64) -> *mut u8 {
        // SAFETY: the invocation owns this trace and a single two-element result.
        let trace = unsafe { &mut *runtime.cast::<Trace>() };
        trace.calls += 1;
        trace.input = Some((value, count));
        if count == 2 {
            trace.banks.heap.cast()
        } else {
            ptr::null_mut()
        }
    }

    unsafe extern "C" fn effect(runtime: *mut c_void, pc: usize) -> i32 {
        // SAFETY: the same trace remains live on the miss path.
        unsafe { (*runtime.cast::<Trace>()).effect = Some(pc) };
        JIT_STATUS_ENGINE_FAULT
    }

    let bodies = [false, true].map(|check| Some(repeat_body(check)));
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &bodies,
            JitTargets::Eager(bodies.len()),
            &CancellationToken::default(),
        )
        .unwrap();
    for (check, clear, count, called, hit) in [
        (false, false, 2, true, true),
        (true, false, 2, false, false),
        (true, true, 2, true, true),
        (false, false, (1u64 << 32) + 2, true, false),
    ] {
        let entry = image.entry(usize::from(check)).unwrap().select(true);
        let mut item = 0u64;
        let source = ptr::from_mut(&mut item).cast::<c_void>();
        let mut result = [source; 2];
        let slot = result.as_mut_ptr().cast();
        let mut roots = [source, ptr::null_mut()];
        let mut scalar = UNWRITTEN;
        let mut trace = Trace::default();
        trace.banks.roots = roots.as_mut_ptr();
        trace.banks.scalars = &mut scalar;
        trace.banks.heap = slot;
        let mut ctx = isolated_context(ptr::from_mut(&mut trace).cast());
        ctx.no_host_handles = u8::from(clear);
        ctx.repeat_ref = Some(repeat);
        ctx.effect = effect;
        let mut out = UNWRITTEN;
        // SAFETY: the banks and inert root identities outlive the entry. Neither
        // the generated body nor the callbacks dereference the object payloads.
        let status = unsafe { entry.invoke(&mut ctx, &count, &mut out) };
        assert_eq!(trace.calls, usize::from(called));
        assert_eq!(trace.input, called.then_some((source, count)));
        if hit {
            assert_eq!((status, trace.effect), (JIT_STATUS_OK, None));
            assert_eq!(roots[1], slot);
        } else {
            assert_eq!((status, trace.effect), (JIT_STATUS_ENGINE_FAULT, Some(7)));
            assert_eq!(roots, [source, ptr::null_mut()]);
            assert_eq!(scalar, count);
        }
    }
}

#[test]
fn preflight_reloads_last_use_repeat_inputs_from_relocated_banks() {
    if !ENABLED {
        return;
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Probe(bool, ArrayKind, u64),
        Stop(usize, usize, [*mut c_void; 3], u64),
        Repeat(*mut c_void, u64),
    }

    #[repr(C)]
    struct Trace {
        banks: JitBanks,
        fresh: *mut *mut c_void,
        count: *mut u64,
        hit: bool,
        events: Vec<Event>,
    }

    unsafe extern "C" fn probe(
        runtime: *mut c_void,
        shape: Shape,
        kind: ArrayKind,
        count: u64,
    ) -> usize {
        // SAFETY: the entry owns its exclusive trace until return.
        let trace = unsafe { &mut *runtime.cast::<Trace>() };
        trace
            .events
            .push(Event::Probe(matches!(shape, Shape::Array), kind, count));
        0
    }

    unsafe extern "C" fn stop(runtime: *mut c_void, pc: usize, bytes: usize) -> i32 {
        // SAFETY: either bank contains two local roots, an outgoing
        // argument and the count. Both banks remain allocated throughout.
        unsafe {
            let trace = &mut *runtime.cast::<Trace>();
            let roots = trace.banks.roots;
            let count = trace.banks.scalars;
            trace.events.push(Event::Stop(
                pc,
                bytes,
                roots.cast::<[*mut c_void; 3]>().read(),
                count.read(),
            ));
            if bytes == READY {
                roots.add(1).write(trace.banks.heap);
            } else {
                // Poison the old bank. The fresh bank also uses distinct
                // sentinels to distinguish a stale SSA read from a reload.
                roots.write(ptr::null_mut());
                count.write(UNWRITTEN);
                trace.banks.roots = trace.fresh;
                trace.banks.scalars = trace.count;
                trace.banks.stress_traced = size_of::<usize>();
            }
        }
        JIT_STATUS_OK
    }

    unsafe extern "C" fn repeat(runtime: *mut c_void, seed: *mut c_void, count: u64) -> *mut u8 {
        // SAFETY: the trace and opaque result stay live through publication.
        let trace = unsafe { &mut *runtime.cast::<Trace>() };
        trace.events.push(Event::Repeat(seed, count));
        if trace.hit {
            trace.banks.heap.cast()
        } else {
            ptr::null_mut()
        }
    }

    let mut body = repeat_body(false);
    body.outgoing_refs = 1;
    body.blocks[0]
        .instructions
        .insert(0, StageRoot { dst: 2, src: 1 });
    body.ssa.local_roots = Some(RootFacts {
        map: Arc::new(LocalRoots {
            locals: 2,
            lanes: Box::new([Box::new([
                Run {
                    through: Point::before(7),
                    live: 0b01,
                },
                Run {
                    through: Point::before(8),
                    live: 0b10,
                },
            ])]),
        }),
        usage: Box::new([
            Usage {
                reads: 2,
                writes: 0,
            },
            Usage {
                reads: 1,
                writes: 1,
            },
        ]),
    });
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body)],
            JitTargets::Eager(1),
            &CancellationToken::default(),
        )
        .unwrap();
    let entry = image.entry(0).unwrap().select(true);
    for hit in [true, false] {
        let mut original = 0u64;
        let mut changed = 0u64;
        let seed = ptr::from_mut(&mut original).cast::<c_void>();
        let replacement = ptr::from_mut(&mut changed).cast();
        let null = ptr::null_mut();
        let mut old = [seed, null, null];
        let mut fresh = [replacement, null, seed];
        let mut first = UNWRITTEN;
        let mut second = 3;
        let mut result = [replacement; 3];
        let slot = result.as_mut_ptr().cast();
        let mut trace = Trace {
            banks: JitBanks {
                roots: old.as_mut_ptr(),
                scalars: &mut first,
                heap: slot,
                ..Default::default()
            },
            fresh: fresh.as_mut_ptr(),
            count: &mut second,
            hit,
            events: Vec::with_capacity(4),
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut trace).cast());
        ctx.repeat_ref = Some(repeat);
        ctx.stress_probe = Some(probe);
        ctx.stress_stop = Some(stop);
        let mut out = UNWRITTEN;
        // SAFETY: all banks and inert root identities outlive the generated
        // entry. The callbacks never dereference an object payload.
        let status = unsafe { entry.invoke(&mut ctx, &2, &mut out) };
        assert_eq!(status, JIT_STATUS_OK);
        let mut expected = vec![
            Event::Probe(true, ArrayKind::Ref, 2),
            Event::Stop(7, 0, [seed, null, seed], 2),
            Event::Repeat(replacement, 3),
        ];
        if !hit {
            expected.push(Event::Stop(7, READY, [replacement, null, seed], 3));
        }
        assert_eq!(trace.events, expected);
        assert_eq!(trace.banks.stress_hits, [0, usize::from(hit)]);
        assert_eq!(trace.banks.stress_uncovered, 0);
        assert_eq!((first, second), (UNWRITTEN, 3));
        assert_eq!(old, [null, null, seed]);
        assert_eq!(fresh, [replacement, slot, seed]);
    }
}

#[test]
fn scalar_repeat_reloads_separate_homes_and_preserves_a_staged_root() {
    if !ENABLED {
        return;
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Probe(bool, ArrayKind, u64),
        Stop(usize, usize, [u64; 3], *mut c_void),
        Repeat(ArrayKind, u64, u64),
    }

    #[repr(C)]
    struct Trace {
        banks: JitBanks,
        fresh_roots: *mut *mut c_void,
        fresh_scalars: *mut u64,
        hit: bool,
        events: Vec<Event>,
    }

    unsafe extern "C" fn probe(
        runtime: *mut c_void,
        shape: Shape,
        kind: ArrayKind,
        count: u64,
    ) -> usize {
        // SAFETY: the entry owns its trace throughout the invocation.
        let trace = unsafe { &mut *runtime.cast::<Trace>() };
        trace
            .events
            .push(Event::Probe(matches!(shape, Shape::Array), kind, count));
        0
    }

    unsafe extern "C" fn stop(runtime: *mut c_void, pc: usize, bytes: usize) -> i32 {
        // SAFETY: both banks contain three words. Root 2 is an unrelated
        // staged argument. Only the completion edge defines root 1.
        unsafe {
            let trace = &mut *runtime.cast::<Trace>();
            let roots = trace.banks.roots;
            let words = trace.banks.scalars.cast::<[u64; 3]>();
            trace
                .events
                .push(Event::Stop(pc, bytes, words.read(), roots.add(2).read()));
            if bytes == READY {
                roots.add(1).write(trace.banks.heap);
            } else {
                words.write([UNWRITTEN; 3]);
                roots.add(2).write(ptr::null_mut());
                trace.banks.roots = trace.fresh_roots;
                trace.banks.scalars = trace.fresh_scalars;
                trace.banks.stress_traced = size_of::<usize>();
            }
        }
        JIT_STATUS_OK
    }

    unsafe extern "C" fn repeat(
        runtime: *mut c_void,
        kind: ArrayKind,
        seed: u64,
        count: u64,
    ) -> *mut u8 {
        // SAFETY: the trace owns the event log and borrows the opaque result.
        let trace = unsafe { &mut *runtime.cast::<Trace>() };
        trace.events.push(Event::Repeat(kind, seed, count));
        if trace.hit {
            trace.banks.heap.cast()
        } else {
            ptr::null_mut()
        }
    }

    let mut body = repeat_body(false);
    body.param_count = 3;
    body.slots = vec![U64, I64, I32];
    body.ssa.homes = Box::new([Scalar(0), Scalar(1), Scalar(2), Root(0), Root(1)]);
    body.refs[1] = SlotType::Value(Ty::array(Box::new(Ty::builtin(BuiltinType::I8))));
    body.outgoing_refs = 1;
    body.blocks[0].instructions = vec![
        StageRoot { dst: 2, src: 3 },
        ArrayRepeat {
            pc: 7,
            storage: ArrayStorage::plain(ArrayKind::I8),
            requires_host_check: false,
            dst: 4,
            value: JitSlot::Scalar(2),
            count: 0,
        },
    ];
    body.blocks[0].terminator = Return {
        pc: 8,
        value: JitSlot::Root(4),
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body)],
            JitTargets::Eager(1),
            &CancellationToken::default(),
        )
        .unwrap();
    let entry = image.entry(0).unwrap().select(true);
    for hit in [true, false] {
        let mut item = 0u64;
        let mut result = [0u8; 17];
        let staged = ptr::from_mut(&mut item).cast::<c_void>();
        let slot = result.as_mut_ptr().cast();
        let null = ptr::null_mut();
        let mut old = [staged, null, null];
        let mut fresh = [staged, null, staged];
        let mut before = [UNWRITTEN; 3];
        // Neither poisoned old homes nor original SSA values match this stop.
        let mut after = [17, UNWRITTEN, (-37i8) as u64];
        let mut trace = Trace {
            banks: JitBanks {
                roots: old.as_mut_ptr(),
                scalars: before.as_mut_ptr(),
                heap: slot,
                ..Default::default()
            },
            fresh_roots: fresh.as_mut_ptr(),
            fresh_scalars: after.as_mut_ptr(),
            hit,
            events: Vec::with_capacity(4),
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut trace).cast());
        ctx.repeat_scalar = Some(repeat);
        ctx.stress_probe = Some(probe);
        ctx.stress_stop = Some(stop);
        let mut out = UNWRITTEN;
        let args = [8, 42, (-12i8) as u64];
        // SAFETY: the entry uses these banks and opaque roots only until return.
        assert_eq!(
            unsafe { entry.invoke(&mut ctx, args.as_ptr(), &mut out) },
            JIT_STATUS_OK
        );
        let mut expected = vec![
            Event::Probe(true, ArrayKind::I8, 8),
            Event::Stop(7, 0, [8, UNWRITTEN, (-12i8) as u64], staged),
            Event::Repeat(ArrayKind::I8, (-37i8) as u64, 17),
        ];
        if !hit {
            expected.push(Event::Stop(
                7,
                READY,
                [17, UNWRITTEN, (-37i8) as u64],
                staged,
            ));
        }
        assert_eq!(trace.events, expected);
        assert_eq!(trace.banks.stress_hits, [0, usize::from(hit)]);
        assert_eq!(trace.banks.stress_uncovered, 0);
        assert_eq!(before, [UNWRITTEN; 3]);
        assert_eq!(old[1], null);
        assert_eq!(fresh[1..], [slot, staged]);
    }
}

#[test]
fn reused_struct_constructor_reads_selection_before_reserving() {
    unsafe extern "C" fn reserve(runtime: *mut c_void, _: usize) -> *mut u8 {
        // SAFETY: this invocation lends one slot for the entire empty struct.
        let banks = unsafe { &mut *runtime.cast::<JitBanks>() };
        mem::take(&mut banks.heap).cast()
    }

    let body = constructor(
        ConstructorKind::Struct,
        AllocationLayout {
            header: u64::from(heap::STRUCT),
            request: 0,
            bitmap: None,
        },
    );
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body)],
            JitTargets::Eager(1),
            &CancellationToken::default(),
        )
        .unwrap();
    let entry = image.entry(0).unwrap().select(true);
    for epoch in [0, u16::MAX - 1, u16::MAX] {
        let mut header = UNWRITTEN;
        let slot = ptr::from_mut(&mut header).cast();
        let mut root = ptr::null_mut();
        let mut banks = JitBanks {
            roots: &mut root,
            heap: slot,
            ..JitBanks::default()
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
        ctx.reserve = Some(reserve);
        ctx.struct_epoch = epoch;
        let mut out = UNWRITTEN;
        // SAFETY: the empty tail and single output root stay live until return.
        let status = unsafe { entry.invoke(&mut ctx, [].as_ptr(), &mut out) };
        if epoch == u16::MAX {
            assert_eq!(status, JIT_STATUS_ENGINE_FAULT);
            assert_eq!(
                (banks.heap, header, root),
                (slot, UNWRITTEN, ptr::null_mut())
            );
        } else {
            assert_eq!((status, root), (JIT_STATUS_OK, slot));
            assert_eq!(header, u64::from(heap::STRUCT) | (u64::from(epoch) << 16));
        }
    }
}

#[test]
fn closure_bitmap_requires_a_live_selection_and_charge_before_commit() {
    #[repr(C)]
    struct Page {
        live: u64,
        base: *mut u64,
        free: u64,
    }

    unsafe extern "C" fn miss(_: *mut c_void, _: usize) -> *mut u8 {
        ptr::null_mut()
    }

    let header = 1u64 << (heap::TAG * 8);
    let body = constructor(
        ConstructorKind::Closure(FunctionRef::new(1)),
        AllocationLayout {
            request: 0x200,
            header,
            bitmap: Some(BitmapSlot {
                stride: 16,
                live: mem::offset_of!(Page, live) as u16,
                base: mem::offset_of!(Page, base) as u16,
                free: mem::offset_of!(Page, free) as u16,
                counter: None,
            }),
        },
    );
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body), None],
            JitTargets::Eager(2),
            &CancellationToken::default(),
        )
        .unwrap();
    let entry = image.entry(0).unwrap().select(true);
    let mut rows = [JitClosureRow::default(); 2];
    // Each call sees the same code, but the old selection can outlive
    // adoption and the row can disappear at the next collection.
    for (count, selected, ceiling, free, succeeds) in [
        (1, 0, 32, 3, false),
        (2, 8, 32, 3, false),
        (2, 9, 32, 3, true),
        (2, 0, 32, 3, false),
        (2, 9, 31, 3, false),
        (2, 9, 32, 1, false),
    ] {
        rows[1] = JitClosureRow {
            image: selected,
            row: u16::from(selected != 0),
        };
        let mut words = [UNWRITTEN; 4];
        let mut page = Page {
            live: 16,
            base: words.as_mut_ptr(),
            free,
        };
        let mut root = ptr::null_mut();
        let mut banks = JitBanks {
            roots: &mut root,
            heap: ptr::from_mut(&mut page).cast(),
            closure_rows: rows.as_ptr(),
            closure_row_count: count,
            ceiling,
            ..JitBanks::default()
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
        ctx.reserve = Some(miss);
        ctx.closure_image = 9;
        let mut out = UNWRITTEN;
        // SAFETY: the row directory, two disjoint slots and root outlive
        // the call. The miss handler leaves them untouched.
        let status = unsafe { entry.invoke(&mut ctx, [].as_ptr(), &mut out) };
        if succeeds {
            assert_eq!((status, root), (JIT_STATUS_OK, page.base.cast()));
            assert_eq!((page.live, page.free, words[0]), (32, 2, header));
        } else {
            assert_eq!((status, root), (JIT_STATUS_ENGINE_FAULT, ptr::null_mut()));
            assert_eq!((page.live, page.free), (16, free));
            assert_eq!(words, [UNWRITTEN; 4]);
        }
    }
}

#[test]
fn short_dynamic_repeats_take_one_bit_without_a_leaf_or_partial_fill() {
    #[repr(C)]
    struct Page {
        live: u64,
        base: *mut u64,
        free: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct State {
        banks: JitBanks,
        leaves: usize,
    }

    unsafe extern "C" fn miss(runtime: *mut c_void, _: *mut c_void, _: u64) -> *mut u8 {
        // SAFETY: the call exclusively owns the test state.
        unsafe { (*runtime.cast::<State>()).leaves += 1 };
        ptr::null_mut()
    }

    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(repeat_body(true))],
            JitTargets::Eager(1),
            &CancellationToken::default(),
        )
        .unwrap();
    let entry = image.entry(0).unwrap().select(true);
    let rows: [RepeatSlot; REPEAT_SLOTS] = std::array::from_fn(|n| {
        let stride = [16, 32, 48, 64, 128]
            .into_iter()
            .find(|&bytes| bytes >= 8 * (n + 1))
            .unwrap();
        RepeatSlot {
            stride: stride as u16,
            live: mem::offset_of!(Page, live) as u16,
            base: mem::offset_of!(Page, base) as u16,
            free: mem::offset_of!(Page, free) as u16,
            header: ((n as u64) << 32) | ((ArrayKind::Ref as u64) << 16) | 256,
            counter: 0,
        }
    });
    for (n, row) in rows.iter().enumerate() {
        let stride = usize::from(row.stride);
        for (free, ceiling, hits, calls) in [
            (6, 16 + stride, true, 0),
            (2, 16 + stride, false, 1),
            (6, 15 + stride, false, 0),
        ] {
            let mut words = [UNWRITTEN; 48];
            let mut page = Page {
                live: 16,
                base: words.as_mut_ptr(),
                free,
            };
            let mut source = 0u64;
            let input = ptr::from_mut(&mut source).cast::<c_void>();
            let mut roots = [input, ptr::null_mut()];
            let mut scalar = UNWRITTEN;
            let mut state = State::default();
            state.banks.roots = roots.as_mut_ptr();
            state.banks.scalars = &mut scalar;
            state.banks.heap = ptr::from_mut(&mut page).cast();
            state.banks.ceiling = ceiling;
            let mut ctx = isolated_context(ptr::from_mut(&mut state).cast());
            ctx.repeat_ref = Some(miss);
            ctx.repeat_slots = rows.as_ptr();
            ctx.no_host_handles = 1;
            let mut out = UNWRITTEN;
            // SAFETY: every row addresses the same live projection. Three
            // slots of the widest class fit in the initialized page.
            let status = unsafe { entry.invoke(&mut ctx, &(n as u64), &mut out) };
            assert_eq!(state.leaves, calls);
            let mut expected = [UNWRITTEN; 48];
            if hits {
                assert_eq!(status, JIT_STATUS_OK);
                let first = stride / 8;
                assert_eq!(roots[1], words.as_mut_ptr().wrapping_add(first).cast());
                assert_eq!((page.free, page.live), (4, ceiling as u64));
                expected[first] = row.header;
                expected[first + 1..first + 1 + n].fill(input.addr() as u64);
            } else {
                assert_eq!(status, JIT_STATUS_ENGINE_FAULT);
                assert_eq!(roots, [input, ptr::null_mut()]);
                assert_eq!((page.free, page.live), (free, 16));
            }
            assert_eq!(words, expected);
        }
    }
}
