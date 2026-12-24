use super::*;
use kagari_codegen::compact::graph::OptConfig;
use kagari_exec::{
    heap,
    ids::FunctionRef,
    jit::{
        Allocation, AllocationLayout, CallSite, ClosureDispatch, ClosureInputs, Constructor,
        ConstructorKind, DirectCall, GroupResult, JitClosureRow,
        JitInstruction::{Allocate, Call, Direct, Dispatch, Equal},
        JitTrapOrigin, LeafExport,
        origins::Part,
    },
    layout::transport::ScalarGroup,
};

// Stop without publishing. This leaves the triggering child's live
// window untouched for inspection at the first Runtime boundary.
#[repr(C)]
#[derive(Default)]
struct Recovery {
    banks: JitBanks,
    argument: Option<(usize, u64)>,
    origin: Option<JitTrapOrigin>,
    polls: Vec<usize>,
}

unsafe extern "C" fn record_trap(runtime: *mut c_void, control: u64, result: u64) -> i32 {
    // SAFETY: both callers in this test lend the same Recovery.
    let recovery = unsafe { &mut *runtime.cast::<Recovery>() };
    if let Some(origin) = JitTrapOrigin::decode(result) {
        recovery.origin = Some(origin);
    }
    (control >> 32) as i32
}

unsafe extern "C" fn record_miss(
    runtime: *mut c_void,
    pc: usize,
    args: *const u64,
    _: *mut u64,
) -> i32 {
    // SAFETY: the caller lends Recovery and each call takes one scalar word.
    let recovery = unsafe { &mut *runtime.cast::<Recovery>() };
    if !args.is_null() {
        recovery.argument = Some((pc, unsafe { args.read() }));
    }
    JIT_STATUS_ENGINE_FAULT
}

#[test]
fn a_scalar_leaf_needs_only_machine_space_and_reports_its_exact_trap() {
    let body = |instructions: Vec<_>, outgoing_scalars, pc| {
        // Each operation defines a new value in the same physical local.
        let result = instructions.len() as u32;
        Some(JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa {
                homes: vec![Scalar(0); instructions.len() + 1].into_boxed_slice(),
                operands: if outgoing_scalars == 0 {
                    Box::new([])
                } else {
                    Box::new([0])
                },
                ..NativeSsa::default()
            },
            overflow: Default::default(),
            slots: vec![I32],
            param_count: 1,
            ref_count: 0,
            refs: Box::new([]),
            outgoing_refs: 0,
            outgoing_scalars,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions,
                terminator: Return {
                    pc,
                    value: JitSlot::Scalar(result),
                },
            }],
        })
    };
    let call = |pc, target| {
        Direct(Box::new(DirectCall {
            scalar_receiver: false,
            slot: (target == 1).then(|| FunctionRef::new(0)),
            captures: None,
            pc,
            target,
            result: JitSlot::Scalar(2),
            args: CallArgs {
                deferred: false,
                ref_base: 0,
                roots: 0,
                scalars: ScalarSnapshot {
                    base: 1,
                    first: 0,
                    count: 1,
                },
            },
        }))
    };
    // Both calls use the original argument after overwriting its home.
    let caller = |pc, target| {
        body(
            vec![Constant { dst: 1, bits: 0 }, call(pc, target)],
            1,
            pc + 2,
        )
    };
    let add = |pc, delta| Numeric {
        fits: false,
        pc,
        op: ScalarOperation::Integer {
            domain: IntegerType::I32,
            op: IntegerBinaryOp::Add,
        },
        dst: 1,
        lhs: Slot(0),
        rhs: Some(Immediate(delta)),
    };
    // The machine child can fail its own add or either expanded add.
    // Both machine edges fit in the outer bound in either mode.
    // General admission still replays the first call at word 3.
    let mut leaf = vec![add(13, 1)];
    unsafe extern "C" fn cancel_expansion(runtime: *mut c_void, raw: usize) -> i32 {
        // SAFETY: The caller keeps Recovery live until this entry returns.
        unsafe { &mut *runtime.cast::<Recovery>() }.polls.push(raw);
        match PollSite::inlined(raw) {
            Some((PollSite::Instruction(27), Some(_))) => JitTrap::Cancelled
                .status(27)
                .unwrap_or(JIT_STATUS_ENGINE_FAULT),
            _ => JIT_STATUS_OK,
        }
    }

    enum Route {
        Cancel,
        Current,
        Adapter,
        Pending,
        Miss,
        Retained,
    }

    let mut probes = vec![
        (41, Route::Current),
        (i32::MAX, Route::Current),
        (41, Route::Miss),
    ];
    if EXECUTION_CANCELLATION {
        probes.push((41, Route::Cancel));
    }
    let outgoing = 1;
    leaf.extend([call(14, 3), Copy { src: 1, dst: 3 }]);
    probes.extend([
        (i32::MAX - 1, Route::Current),
        (i32::MAX - 1, Route::Adapter),
        (i32::MAX - 1, Route::Pending),
        (i32::MAX - 2, Route::Retained),
    ]);
    leaf.extend(
        (leaf.len() as u32..=OptConfig::default().growth as u32)
            .map(|src| Copy { src, dst: src + 1 }),
    );
    let leaf = body(leaf, outgoing, 17 + OptConfig::default().growth);
    // Forward the original argument over two additional calls. The
    // deepest trap must include each suspended expansion in order.
    let inner = body(vec![add(21, 2), call(22, 4)], 1, 24);
    let deepest = body(vec![add(31, 3)], 0, 32);
    let mut middle = caller(8, 2);
    middle.as_mut().unwrap().export_leaf = Some(LeafExport::Slot(0));
    // Force a physical frame by requiring a callback after the call.
    // The same machine leaf must trap before that effect is reached.
    let framed = {
        let mut body = caller(8, 2).unwrap();
        body.blocks[0].instructions.push(Effect {
            pc: 9,
            inputs: [JitSlot::Empty; 3],
            output: JitSlot::Empty,
        });
        Some(body)
    };
    let parent = caller(3, 7);
    let mut bodies = [
        caller(3, 1),
        middle,
        leaf,
        inner,
        caller(25, 5),
        caller(27, 6),
        deepest,
        framed,
        parent,
    ];
    // A patch can compile a subset in a new order. Runtime sees the relocated
    // addresses while assumptions and machine debug paths keep local indices.
    let poll_body = (1 << 22) - 1;
    for (index, origin) in [(2, 102), (3, 103), (5, poll_body), (6, u32::MAX)] {
        bodies[index].as_mut().unwrap().ssa.origin = Some(origin);
    }
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&bodies, &CancellationToken::default())
        .unwrap();
    // The exported middle core calls a real machine child. Body 2
    // absorbed all four descendants, including both intervening callers.
    assert_eq!(image.entry(1).unwrap().assumptions(), &[2]);
    assert_eq!(image.entry(2).unwrap().assumptions(), &[3, 4, 5, 6]);
    assert_eq!(image.entry(8).unwrap().assumptions(), &[7]);
    assert!(image.entry(6).unwrap().assumptions().is_empty());
    {
        let owner = image
            .functions()
            .iter()
            .find(|f| f.part == Part::Core && f.body == 2)
            .unwrap();
        let mut paths = Vec::new();
        let mut end = 0;
        for range in &owner.faults {
            assert!(end <= range.start && range.start < range.end);
            if end < range.start {
                assert!(image.fault_path(owner.start + end as usize).is_none());
            }
            end = range.end;
            let path = |offset: u32| {
                let (trap, frames) = image.fault_path(owner.start + offset as usize).unwrap();
                assert_eq!(trap, JitTrap::Overflow);
                frames.map(|p| (p.body, p.word)).collect::<Vec<_>>()
            };
            let start = path(range.start);
            assert_eq!(path(range.end - 1), start);
            paths.push(start);
        }
        assert!(end <= owner.bytes);
        paths.sort();
        paths.dedup();
        assert_eq!(
            paths,
            [
                vec![(2, 13)],
                vec![(3, 21), (2, 14)],
                vec![(6, 31), (5, 27), (4, 25), (3, 22), (2, 14)]
            ]
        );
        // The public adapter reports the same trap relative to its own
        // physical frame, with no parent available for a finish callback.
        let mut ctx = JitVmCtx::new(
            ptr::null_mut(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        ctx.capacity = JitCapacity::available(0, 0, [0, 0]);
        let mut out = UNWRITTEN;
        let input = [(i32::MAX - 1) as u64];
        let code = image.entry(2).unwrap().select(true);
        // SAFETY: the scalar body has no roots, callbacks or machine calls.
        let status = unsafe { code.invoke(&mut ctx, input.as_ptr(), &mut out) };
        assert_eq!(status, JitTrap::Overflow.status(21).unwrap());
        assert_eq!(
            JitTrapOrigin::decode(ctx.trap_origin),
            Some(JitTrapOrigin {
                body: 103,
                caller_pc: 14
            })
        );
        assert_eq!((ctx.return_pc, out), (usize::MAX, UNWRITTEN));
    }
    for (input, route) in probes {
        let mut sites = [u32::MAX; 2];
        let mut scalars = [input as u64, 0, 0];
        let mut recovery = Recovery {
            origin: None,
            polls: Vec::new(),
            argument: None,
            banks: JitBanks {
                sites: sites.as_mut_ptr(),
                scalars: scalars.as_mut_ptr(),
                staged: scalars.as_mut_ptr().wrapping_add(1),
                ..JitBanks::default()
            },
        };
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut recovery).cast(),
            cancel_expansion,
            record_miss,
            unexpected_effect,
        );
        let admitted = !matches!(route, Route::Miss);
        if matches!(route, Route::Cancel) {
            ctx.cancel_flag = &REQUESTED;
        }
        let current = matches!(
            route,
            Route::Cancel | Route::Current | Route::Adapter | Route::Pending
        );
        let mut page = [JitLeafBinding::default(); 64];
        let directory;
        ctx.capacity = if matches!(route, Route::Pending) {
            JitCapacity::available(1, 1 + u32::from(admitted), [0, 2])
        } else if current {
            JitCapacity::available(0, 0, [0, 0])
        } else if matches!(route, Route::Retained) {
            // The deepest failure crosses a stable slot into a core
            // whose own machine call is included in its exported bound.
            let (function, _) = image.entry(1).unwrap().leaf().unwrap();
            page[0] = JitLeafBinding {
                signature: 0,
                function: Some(function),
                body: 1,
            };
            directory = [page.as_ptr().cast()];
            ctx.bindings = directory.as_ptr();
            JitCapacity::RETAINED
        } else {
            JitCapacity::INACTIVE
        };
        ctx.finish = Some(record_trap);
        let mut out = UNWRITTEN;
        let entry = image
            .entry(match route {
                Route::Adapter => 7,
                Route::Pending => 8,
                _ => 0,
            })
            .unwrap();
        // SAFETY: the polling and pending paths can borrow the middle
        // window and one PC. Both calls have their scalar operand.
        // Slot zero names the pinned middle core whenever enabled.
        let status = unsafe {
            entry
                .select(current)
                .invoke(&mut ctx, scalars.as_ptr(), &mut out)
        };
        let banks = recovery.banks;
        if !admitted {
            // The miss must still recover the value preceding the overwrite.
            assert_eq!(ctx.direct_entries, 0);
            assert_eq!(recovery.argument, Some((3, 41)));
            assert_eq!((banks.pending, sites), (0, [u32::MAX; 2]));
            assert_eq!(status, JIT_STATUS_ENGINE_FAULT);
            assert_eq!((ctx.return_pc, out), (usize::MAX, UNWRITTEN));
            continue;
        }
        assert_eq!(recovery.argument, None);
        let adapter = matches!(route, Route::Adapter);
        assert_eq!(
            ctx.direct_entries,
            counted_private(if adapter { 1 } else { 2 })
        );
        if matches!(route, Route::Cancel) {
            // The unframed innermost poll names the expansion within
            // body 2. Two machine returns rebase it to the public caller.
            let raw = *recovery.polls.last().unwrap();
            assert_ne!(raw & PollSite::UNFRAMED, 0);
            assert_eq!(
                PollSite::inlined(raw),
                Some((
                    PollSite::Instruction(27),
                    Some(JitTrapOrigin {
                        body: poll_body,
                        caller_pc: 14
                    })
                ))
            );
            assert_eq!(
                JitTrapOrigin::decode(ctx.trap_origin),
                Some(JitTrapOrigin {
                    body: poll_body,
                    caller_pc: 3
                })
            );
            assert_eq!(status, JitTrap::Cancelled.status(27).unwrap());
            assert_eq!((ctx.return_pc, out), (usize::MAX, UNWRITTEN));
            assert_eq!((banks.pending, sites), (0, [u32::MAX; 2]));
        } else if input != 41 {
            let (body, word) = match i32::MAX - input {
                0 => (102, 13),
                1 => (103, 21),
                2 => (u32::MAX, 31),
                _ => unreachable!(),
            };
            assert_eq!(status, JitTrap::Overflow.status(word).unwrap());
            assert_eq!((ctx.return_pc, out), (usize::MAX, UNWRITTEN));
            if matches!(route, Route::Pending) {
                assert_eq!((banks.pending, sites), (1, [3, u32::MAX]));
                assert_eq!(recovery.origin, Some(JitTrapOrigin { body, caller_pc: 8 }));
            } else {
                assert_eq!((banks.pending, sites), (0, [u32::MAX; 2]));
                assert_eq!(recovery.origin, None);
                assert_eq!(
                    JitTrapOrigin::decode(ctx.trap_origin),
                    Some(JitTrapOrigin {
                        body,
                        caller_pc: if adapter { 8 } else { 3 }
                    })
                );
            }
        } else {
            assert_eq!((status, ctx.return_pc, out), (JIT_STATUS_OK, 5, 42));
            assert_eq!((banks.pending, sites), (0, [u32::MAX; 2]));
        }
    }
}

#[test]
fn after_a_wide_child_both_a_pending_trap_and_a_public_return_expose_precise_roots() {
    unsafe extern "C" fn back(runtime: *mut c_void, site: usize) -> i32 {
        // SAFETY: the synchronous entry lends this recovery until return.
        unsafe { &mut *runtime.cast::<Recovery>() }.polls.push(site);
        JIT_STATUS_OK
    }

    let call = |pc, target, bases: [u16; 2]| {
        Direct(Box::new(DirectCall {
            scalar_receiver: false,
            slot: None,
            captures: None,
            pc,
            target,
            result: JitSlot::Empty,
            args: CallArgs {
                deferred: false,
                ref_base: bases[0],
                roots: 0,
                scalars: ScalarSnapshot {
                    base: bases[1],
                    first: 0,
                    count: 0,
                },
            },
        }))
    };
    let body = |local_refs, outgoing_refs, instructions, terminator| {
        Some(JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa::default(),
            overflow: Default::default(),
            slots: vec![],
            param_count: 0,
            ref_count: 0,
            refs: tag_slots(local_refs),
            outgoing_refs,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions,
                terminator,
            }],
        })
    };
    let done = || Return {
        pc: 18,
        value: JitSlot::Empty,
    };
    // The middle frame owns local 33. Its first child dirties
    // [34, 74). The second stages a high argument on one incoming path
    // only. The trap must expose initialized holes, that exact argument
    // and an empty suffix on both paths, plus both outer loop copies.
    let mut trapping = body(
        2,
        38,
        vec![
            StaticRoot {
                pc: 10,
                slot: Some(0),
                dst: 0,
            },
            StaticRoot {
                pc: 11,
                slot: Some(1),
                dst: 1,
            },
            Equal {
                pc: 12,
                dst: 2,
                left: 0,
                right: 1,
                text: false,
                invert: false,
            },
        ],
        Branch {
            condition: Truthy(2),
            yes: 1,
            no: 2,
        },
    )
    .unwrap();
    trapping.slots = vec![Bool];
    trapping.ssa.homes = Box::new([Root(0), Root(1), Scalar(0)]);
    trapping.blocks.extend([
        JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![StageRoot { src: 0, dst: 34 }],
            terminator: Jump {
                target: 2,
                kind: JumpKind::Forward,
            },
        },
        JitBlock {
            parameters: Default::default(),
            staged_entry: 33,
            instructions: vec![],
            terminator: Trap { pc: 17 },
        },
    ]);
    // The staged arm fails inside an expanded
    // Unit call. Its parent already has a pending frame. The failure
    // payload must survive even though no success value would be read.
    let nested = {
        trapping.blocks[2].terminator = Branch {
            condition: Truthy(2),
            yes: 3,
            no: 4,
        };
        trapping.blocks.extend([
            JitBlock {
                parameters: Default::default(),
                staged_entry: 33,
                instructions: vec![call(15, 6, [2, 1])],
                terminator: done(),
            },
            JitBlock {
                parameters: Default::default(),
                staged_entry: 33,
                instructions: vec![],
                terminator: Trap { pc: 17 },
            },
        ]);
        let mut child = body(
            0,
            0,
            vec![Constant { dst: 0, bits: 1 }],
            Branch {
                condition: Truthy(0),
                yes: 1,
                no: 2,
            },
        )
        .unwrap();
        child.slots = vec![Bool];
        child.ssa.origin = Some(106);
        child.ssa.homes = Box::new([Scalar(0)]);
        child
            .blocks
            .extend([Trap { pc: 21 }, done()].map(|terminator| JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![],
                terminator,
            }));
        Some(child)
    };
    let mut dirty = vec![StaticRoot {
        pc: 11,
        slot: Some(0),
        dst: 0,
    }];
    dirty.extend((1..40).map(|dst| CopyRoot { src: 0, dst }));
    let mut dirty = body(40, 0, dirty, done()).unwrap();
    dirty.ssa.homes = (0..40).map(Root).collect();
    // Exercise a successful poll while borrowing the renewed window.
    // The public adapter must still retire roots from its own base.
    dirty.blocks[0].terminator = Jump {
        target: 1,
        kind: JumpKind::BackEdge(12),
    };
    dirty.blocks.push(JitBlock {
        parameters: Default::default(),
        staged_entry: 0,
        instructions: vec![],
        terminator: done(),
    });
    let mut outer = body(33, 1, vec![call(3, 1, [33, 2])], done()).unwrap();
    outer.slots = vec![I32; 2];
    // The second iteration must copy the new root through the same header
    // that carries the index. Only the first iteration sees the ingress tag.
    let mut parameters = BlockParams::default();
    let mut joins = Vec::new();
    let predecessors = [0, BlockParams::ENTRY];
    parameters.push(&mut joins, &predecessors, 3, [8, 0]);
    parameters.push(&mut joins, &predecessors, 4, [7, 2]);
    outer.ssa = NativeSsa {
        homes: Box::new([
            Scalar(0),
            Scalar(1),
            Root(0),
            Scalar(0),
            Root(0),
            Root(32),
            Root(1),
            Root(0),
            Scalar(0),
        ]),
        joins: joins.into_boxed_slice(),
        operands: Box::new([]),
        ..NativeSsa::default()
    };
    outer.param_count = 2;
    outer.ref_count = 1;
    outer.blocks.insert(
        0,
        JitBlock {
            parameters,
            staged_entry: 0,
            instructions: vec![
                CopyRoot { src: 4, dst: 5 },
                CopyRoot { src: 5, dst: 6 },
                StaticRoot {
                    pc: 0,
                    slot: Some(0),
                    dst: 7,
                },
            ],
            terminator: ForLoop {
                predicate: LoopPredicate::Less,
                pc: 1,
                index: 3,
                next: 8,
                limit: 1,
                step: 1,
                back: 0,
                exit: 1,
            },
        },
    );
    let bodies = [
        Some(outer),
        body(1, 2, vec![call(5, 2, [1, 0]), call(8, 3, [1, 0])], done()),
        Some(dirty),
        Some(trapping),
        // Enter the same kind of core via C. The first effect relocates
        // its bank. Its child then borrows all 40 outgoing slots.
        body(
            1,
            40,
            vec![
                Effect {
                    pc: 1,
                    inputs: [JitSlot::Empty; 3],
                    output: JitSlot::Empty,
                },
                call(4, 2, [1, 0]),
            ],
            done(),
        ),
        body(0, 0, vec![call(2, 4, [0, 0])], done()),
        nested,
    ];
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&bodies, &CancellationToken::default())
        .unwrap();
    let held = ptr::without_provenance_mut(5);
    let other = ptr::without_provenance_mut(9);
    for (second, staged) in [(held, held), (other, ptr::null_mut())] {
        let cells = [held, second];
        let mut roots = [ptr::null_mut(); 74];
        roots[0] = other;
        let mut scalars = [0; 3];
        let mut sites = [u32::MAX; 2];
        let banks = JitBanks {
            sites: sites.as_mut_ptr(),
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
            staged: scalars.as_mut_ptr().wrapping_add(2),
            static_roots: cells.as_ptr(),
            ..JitBanks::default()
        };

        let mut recovery = Recovery {
            banks,
            ..Recovery::default()
        };
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut recovery).cast(),
            back,
            unexpected_call,
            unexpected_effect,
        );
        ctx.cancel_flag = &REQUESTED;
        ctx.capacity = JitCapacity::available(2, 2, [41, 1]);
        ctx.finish = Some(record_trap);
        let mut out = UNWRITTEN;
        let entry = image.entry(0).unwrap();
        // SAFETY: both admitted call levels fit. The outer scalar pair, all
        // root words and static cell live through this non-collecting invocation.
        let status = unsafe {
            entry
                .select(true)
                .invoke(&mut ctx, [0, 2].as_ptr(), &mut out)
        };
        let banks = recovery.banks;
        let expanded = second == held;
        let mut expected = Vec::new();
        if EXECUTION_CANCELLATION {
            expected.extend([PollSite::ForLoopBackEdge(1).encode().unwrap(), 3, 5, 12, 8]);
            if expanded {
                expected.push(15);
            }
        }
        assert_eq!(recovery.polls, expected);
        let pc = if expanded { 21 } else { 17 };
        assert_eq!(status, JitTrap::Trap.status(pc).unwrap());
        assert_eq!(
            recovery.origin,
            expanded.then_some(JitTrapOrigin {
                body: 106,
                caller_pc: 15
            })
        );
        assert_eq!(ctx.direct_entries, counted_private(3));
        assert_eq!(sites, [3, 8]);
        assert_eq!(banks.pending, 2);
        assert_eq!(banks.roots, roots.as_mut_ptr().wrapping_add(34));
        assert_eq!(roots[..2], [held, held]);
        assert_eq!(roots[2..32], [ptr::null_mut(); 30]);
        assert_eq!(roots[32], held);
        assert_eq!(roots[33..36], [ptr::null_mut(), held, second]);
        assert_eq!(roots[36..68], [ptr::null_mut(); 32]);
        assert_eq!(roots[68], staged);
        assert_eq!(roots[69..], [ptr::null_mut(); 5]);
    }

    #[repr(C)]
    struct Renewal {
        banks: JitBanks,
        fresh: *mut *mut c_void,
        observed: Option<(usize, *mut *mut c_void)>,
    }

    unsafe extern "C" fn observe(runtime: *mut c_void, site: usize) -> i32 {
        // SAFETY: entry four borrows this renewal through its child.
        let state = unsafe { &mut *runtime.cast::<Renewal>() };
        if site == PollSite::Instruction(4).encode().unwrap()
            && state.banks.pending == 0
            && state.banks.roots == state.fresh
        {
            return JIT_STATUS_OK;
        }
        if site != PollSite::Instruction(12).encode().unwrap() || state.observed.is_some() {
            return JIT_STATUS_ENGINE_FAULT;
        }
        state.observed = Some((state.banks.pending, state.banks.roots));
        JIT_STATUS_OK
    }

    unsafe extern "C" fn renew(runtime: *mut c_void, pc: usize) -> i32 {
        // SAFETY: entry four lends this exact renewal and both banks.
        let state = unsafe { &mut *runtime.cast::<Renewal>() };
        if pc != 1 || state.banks.pending != 0 {
            return JIT_STATUS_ENGINE_FAULT;
        }
        // SAFETY: the discarded bank has exactly 41 words. Poison it to
        // distinguish any later writes through the obsolete base.
        unsafe {
            state
                .banks
                .roots
                .cast::<[*mut c_void; 41]>()
                .write([ptr::without_provenance_mut(9); 41]);
        }
        state.banks.roots = state.fresh;
        JIT_STATUS_OK
    }

    let mut previous = [ptr::null_mut(); 41];
    previous[0] = held;
    let mut fresh = [ptr::null_mut(); 42];
    fresh[0] = held;
    fresh[41] = other;
    let mut site = u32::MAX;
    let mut renewal = Renewal {
        banks: JitBanks {
            sites: &mut site,
            roots: previous.as_mut_ptr(),
            static_roots: &held,
            ..JitBanks::default()
        },
        fresh: fresh.as_mut_ptr(),
        observed: None,
    };
    let mut ctx = JitVmCtx::new(
        ptr::from_mut(&mut renewal).cast(),
        observe,
        unexpected_call,
        renew,
    );
    ctx.cancel_flag = &REQUESTED;
    ctx.capacity = JitCapacity::available(1, 1, [40, 0]);
    let mut out = UNWRITTEN;
    // SAFETY: only the 40-root child can enter. It has no scalar inputs
    // and does not need a second site. Both banks stay live for inspection.
    let status = unsafe {
        image
            .entry(4)
            .unwrap()
            .select(true)
            .invoke(&mut ctx, [].as_ptr(), &mut out)
    };
    assert_eq!((status, site), (JIT_STATUS_OK, 4));
    assert_eq!(ctx.direct_entries, counted_private(1));
    assert_eq!(
        renewal.observed,
        EXECUTION_CANCELLATION.then_some((1, fresh.as_mut_ptr().wrapping_add(1)))
    );
    assert_eq!(renewal.banks.pending, 0);
    assert_eq!(renewal.banks.roots, fresh.as_mut_ptr());
    assert_eq!(previous, [other; 41]);
    assert_eq!(fresh[0], held);
    assert_eq!(fresh[1..41], [ptr::null_mut(); 40]);
    assert_eq!(fresh[41], other);
}

fn choose_root(export: LeafExport) -> JitBody {
    let exit = |pc, src, dst| JitBlock {
        parameters: Default::default(),
        staged_entry: 0,
        instructions: vec![CopyRoot { src, dst }],
        terminator: Return {
            pc,
            value: JitSlot::Root(dst),
        },
    };
    JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: Some(export),
        ssa: NativeSsa {
            homes: Box::new([Scalar(0), Root(0), Root(1), Root(3), Root(2)]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![Bool],
        param_count: 1,
        ref_count: 2,
        refs: tag_slots(4),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![
            JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![],
                terminator: Branch {
                    condition: Truthy(0),
                    yes: 1,
                    no: 2,
                },
            },
            exit(4, 1, 3),
            exit(7, 2, 4),
        ],
    }
}

#[test]
fn leaf_adapter_publishes_only_the_selected_reference_home() {
    let body = choose_root(LeafExport::Slot(0));
    // A group adds a reply address without displacing either root input.
    // Only the leaf adapter can decode the selected home from the high word.
    let mut mixed = body.clone();
    mixed.export_leaf = Some(LeafExport::Slot(1));
    mixed.group_result = Some(GroupResult {
        words: ScalarGroup::One([I32]),
        root: true,
    });
    let bits = (-17i32) as u64;
    mixed.slots.push(I32);
    mixed.ssa.homes = Box::new([Scalar(0), Root(0), Root(1), Root(3), Root(2), Scalar(1)]);
    mixed.blocks[0].instructions.push(Constant { dst: 5, bits });
    for block in &mut mixed.blocks {
        if let Return { value, .. } = &mut block.terminator
            && let JitSlot::Root(id) = *value
        {
            *value = JitSlot::Group(ScalarGroup::One([5]), Some(id));
        }
    }
    let closure = choose_root(LeafExport::Closure {
        signature: 1,
        tag: 1,
        refs: 1,
        scalars: 1,
    });
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body), Some(mixed), Some(closure)],
            &CancellationToken::default(),
        )
        .unwrap();
    let left = ptr::without_provenance_mut(5);
    let right = ptr::without_provenance_mut(9);
    let empty = ptr::null_mut();
    for index in 0..3 {
        let entry = image.entry(index).unwrap();
        assert!(entry.leaf().is_some());
        for (flag, pc, expected) in [(1, 4, [empty, left]), (0, 7, [right, empty])] {
            let mut roots = [left, right, empty, empty];
            let mut banks = JitBanks {
                roots: roots.as_mut_ptr(),
                ..JitBanks::default()
            };
            let mut ctx = JitVmCtx::new(
                ptr::from_mut(&mut banks).cast(),
                unexpected_poll,
                unexpected_call,
                unexpected_effect,
            );
            let mut out = [UNWRITTEN; 3];
            // SAFETY: four slots hold both inputs and destinations. The
            // disjoint reply covers one scalar and the completion marker.
            let status = unsafe {
                entry
                    .select(true)
                    .invoke(&mut ctx, [flag].as_ptr(), out.as_mut_ptr())
            };
            assert_eq!((status, ctx.return_pc), (JIT_STATUS_OK, pc));
            assert_eq!(
                out,
                if index == 1 {
                    [bits, 5, UNWRITTEN]
                } else {
                    [UNWRITTEN; 3]
                }
            );
            assert_eq!(roots[2..], expected);
        }
    }
}

#[test]
fn a_retained_interface_call_distinguishes_slot_zero_from_a_native_method() {
    unsafe extern "C" fn lookup(
        rows: *const c_void,
        app: u32,
        ancestor: u32,
        ordinal: u32,
    ) -> usize {
        if (app, ancestor, ordinal) != (17, 2, 3) {
            return usize::MAX;
        }
        // SAFETY: each invocation lends its one selected row.
        unsafe { *rows.cast::<usize>() }
    }

    unsafe extern "C" fn replay(_: *mut c_void, pc: usize, _: *const u64, _: *mut u64) -> i32 {
        if pc == 12 {
            JIT_STATUS_CANCELLED
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }

    let leaf = JitBody {
        overflow: Default::default(),
        group_result: None,
        scalar_receiver: true,
        export_leaf: Some(LeafExport::Slot(0)),
        slots: vec![I32],
        param_count: 1,
        ref_count: 0,
        refs: Box::default(),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: scalars(&[0]),
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![],
            terminator: Return {
                pc: 1,
                value: JitSlot::Scalar(0),
            },
        }],
    };
    let mut caller = leaf.clone();
    caller.scalar_receiver = false;
    caller.export_leaf = None;
    caller.ref_count = 1;
    caller.refs = tag_slots(1);
    caller.param_count = 0;
    caller.ssa.homes = Box::new([Root(0), Scalar(0)]);
    let result = JitSlot::Scalar(1);
    caller.blocks[0].instructions.push(Call(CallSite {
        pc: 12,
        target: CallTarget::Interface {
            receiver: 0,
            implementation: None,
            ancestor: 2,
            method: 3,
        },
        self_tail: false,
        args: Default::default(),
        result,
    }));
    caller.blocks[0].terminator = Return {
        pc: 14,
        value: result,
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&[Some(leaf), Some(caller)], &CancellationToken::default())
        .unwrap();
    let entry = image.entry(1).unwrap();
    assert!(entry.assumptions().is_empty());
    let mut page = [JitLeafBinding::default(); 64];
    page[0].function = Some(image.entry(0).unwrap().leaf().unwrap().0);
    let directory = sparse_directory(&page, [127; 4]);
    for (slot, expected) in [
        (0usize, (JIT_STATUS_OK, 42)),
        (u32::MAX as usize - 63, (JIT_STATUS_OK, 42)),
        (u32::MAX as usize - 127, (JIT_STATUS_CANCELLED, UNWRITTEN)),
        (96 * 64, (JIT_STATUS_CANCELLED, UNWRITTEN)),
        (usize::MAX, (JIT_STATUS_CANCELLED, UNWRITTEN)),
    ] {
        let header = (17u64 << 32)
            | (u64::from(heap::INTERFACE_SCALAR) << 16)
            | (u64::from(heap::INTERFACE) << 8);
        let mut boxed = [header, 42];
        let mut root = boxed.as_mut_ptr().cast();
        let mut banks = JitBanks {
            roots: &mut root,
            ..Default::default()
        };
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            replay,
            unexpected_effect,
        );
        ctx.capacity = JitCapacity::RETAINED;
        ctx.bindings = directory[0].as_ptr();
        ctx.method_rows = ptr::from_ref(&slot).cast();
        ctx.method_slot = Some(lookup);
        let mut out = UNWRITTEN;
        // SAFETY: the box, selected row and scalar receiver leaf remain live.
        let status = unsafe { entry.select(false).invoke(&mut ctx, [].as_ptr(), &mut out) };
        assert_eq!((status, out), expected);
    }
}

#[test]
fn reused_struct_constructor_reads_selection_before_reserving() {
    unsafe extern "C" fn reserve(runtime: *mut c_void, _: usize) -> *mut u8 {
        // SAFETY: this invocation lends one slot for the entire empty struct.
        let banks = unsafe { &mut *runtime.cast::<JitBanks>() };
        mem::take(&mut banks.heap).cast()
    }

    let body = JitBody {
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
                    kind: ConstructorKind::Struct,
                    requires_host_check: false,
                    args: CallArgs::default(),
                },
                layout: AllocationLayout {
                    header: u64::from(heap::STRUCT),
                    request: 0,
                    bitmap: None,
                },
            }))],
            terminator: Return {
                pc: 1,
                value: JitSlot::Root(1),
            },
        }],
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&[Some(body)], &CancellationToken::default())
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
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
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
fn unpredicted_terminal_closure_borrows_captures_across_adoptions() {
    let leaf = choose_root(LeafExport::Closure {
        signature: 7,
        tag: 65,
        refs: 1,
        scalars: 1,
    });
    // A framed prediction is tested first. Its image mismatch must not
    // block an unpredicted terminal leaf with the same signature.
    let mut framed = leaf.clone();
    framed.export_leaf = None;
    framed.ref_count = 1;
    framed.blocks.truncate(1);
    framed.blocks[0].terminator = Return {
        pc: 2,
        value: JitSlot::Root(1),
    };
    framed.blocks[0].instructions.push(Effect {
        pc: 1,
        inputs: [JitSlot::Empty; 3],
        output: JitSlot::Empty,
    });
    let args = CallArgs {
        deferred: false,
        ref_base: 2,
        roots: 1,
        scalars: ScalarSnapshot::default(),
    };
    let result = JitSlot::Root(3);
    let caller = JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([Root(0), Root(1), Root(1), Root(1)]),
            operands: Box::new([1]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![],
        param_count: 0,
        ref_count: 2,
        refs: tag_slots(2),
        outgoing_refs: 1,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![
                // The explicit argument is frozen before its local is replaced.
                StageRoot { dst: 2, src: 1 },
                CopyRoot { dst: 2, src: 0 },
                Dispatch(Box::new(ClosureDispatch {
                    call: CallSite {
                        pc: 4,
                        self_tail: false,
                        target: CallTarget::Closure(0),
                        args,
                        result,
                    },
                    signature: Some(7),
                    arms: Box::new([DirectCall {
                        pc: 4,
                        target: 2,
                        slot: None,
                        scalar_receiver: false,
                        captures: Some(ClosureInputs {
                            receiver: 0,
                            refs: 0,
                            scalars: 1,
                            dispatch_tag: 64,
                        }),
                        args,
                        result,
                    }]),
                    from_input: false,
                })),
            ],
            terminator: Return {
                pc: 6,
                value: result,
            },
        }],
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(leaf), Some(caller), Some(framed)],
            &CancellationToken::default(),
        )
        .unwrap();
    let (function, _) = image.entry(0).unwrap().leaf().unwrap();
    let caller = image.entry(1).unwrap();
    assert_eq!(caller.assumptions(), &[2], "framed prediction must survive");
    let entry = caller.select(true);
    let empty = [JitLeafBinding::default(); 64];
    let captured = ptr::without_provenance_mut(5);
    let explicit = ptr::without_provenance_mut(9);
    let mut rows = [JitClosureRow::default(); 66];
    rows[65] = JitClosureRow { image: 11, row: 1 };
    for (flag, signature, count, credit, image, expected) in [
        (1, 7, 66, 1, 11, Some(captured)),
        (0, 7, 66, 1, 11, Some(explicit)),
        (1, 8, 66, 1, 11, None),
        (1, 7, 65, 1, 11, None),
        (1, 7, 66, 0, 11, None),
        // The same live tag and signature still name this unframed leaf.
        (1, 7, 66, 1, 12, Some(captured)),
    ] {
        let mut page = empty;
        page[1] = JitLeafBinding {
            function: Some(function),
            body: 0,
            signature,
        };
        let pages = [empty.as_ptr().cast(), page.as_ptr().cast()];
        // Tag 65, one root followed by one packed Boolean.
        let mut closure = [(65 << 16) | (1 << 32) | (1 << 48), captured as u64, flag];
        let owner = closure.as_mut_ptr().cast();
        let mut roots = [owner, explicit, ptr::null_mut()];
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            closure_rows: rows.as_ptr(),
            closure_row_count: rows.len(),
            ..JitBanks::default()
        };
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        ctx.capacity = JitCapacity::available(0, credit, [0, 0]);
        ctx.closures = pages.as_ptr();
        ctx.closure_count = count;
        ctx.closure_image = image;
        let mut out = UNWRITTEN;
        // SAFETY: both pages, the live closure and the caller's staged
        // window survive the invocation. No ordinary bindings are installed.
        let status = unsafe { entry.invoke(&mut ctx, [].as_ptr(), &mut out) };
        assert_eq!(out, UNWRITTEN);
        if let Some(value) = expected {
            assert_eq!((status, ctx.return_pc), (JIT_STATUS_OK, 6));
            assert_eq!(ctx.direct_entries, counted_private(1));
            assert_eq!(roots, [owner, value, ptr::null_mut()]);
        } else {
            assert_eq!((status, ctx.direct_entries), (JIT_STATUS_ENGINE_FAULT, 0));
            assert_eq!(roots, [owner, owner, explicit]);
        }
    }
}
