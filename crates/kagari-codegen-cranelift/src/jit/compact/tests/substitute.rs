use super::*;
use crate::jit::compact::plan::REGION_BUDGET;
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    heap::{self, ArrayKind},
    inline::{Input, Right, ScalarExpr, Step},
    jit::{
        DirectCall, EnumOp, InlineArgs, InlineBody, InlineCall, InstalledOp,
        JitInstruction::{Direct, Enum, Equal, Inline, Literal, Primitive},
        JitTrapOrigin, ScalarPrimitive, TagStorage,
    },
};

#[test]
fn compact_jit_scalar_leaf_polls_once_on_the_selected_route() {
    let sum = |result| InlineBody::Scalar {
        result,
        value: ScalarExpr::Single(Step::Numeric {
            op: ScalarOperation::Integer {
                domain: IntegerType::I32,
                op: IntegerBinaryOp::Add,
            },
            lhs: Input::Param(0),
            rhs: Some(Right::Input(Input::Param(1))),
        }),
    };
    let site = InlineCall {
        target: CallTarget::Current(0),
        pc: 42,
        args: InlineArgs::Snapshot(ScalarSnapshot {
            first: 3,
            base: 3,
            count: 3,
        }),
        depth: 1,
        body: sum(5),
    };
    // The inactive route must still replay a snapshot starting one word later.
    let larger = InlineCall {
        pc: 40,
        args: InlineArgs::Snapshot(ScalarSnapshot {
            first: 0,
            base: 4,
            count: 3,
        }),
        body: sum(3),
        ..site.clone()
    };
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            inherited: false,
            // The second branch overwrites slot one before its call.
            ssa: NativeSsa {
                local_roots: None,
                homes: Box::new([0, 1, 2, 0, 1, 0, 0].map(Scalar)),
                operands: Box::new([0, 1, 2, 0, 4, 2]),
                joins: Box::new([]),
            },
            overflow: Default::default(),
            slots: vec![I32; 3],
            param_count: 3,
            ref_count: 0,
            refs: Box::new([]),
            outgoing_refs: 0,
            outgoing_scalars: 4,
            blocks: vec![
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Branch {
                        condition: LessI32 {
                            lhs: 2,
                            rhs: Immediate(1),
                        },
                        yes: 1,
                        no: 2,
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![Inline(Box::new(larger))],
                    terminator: Return {
                        pc: 41,
                        value: JitSlot::Scalar(3),
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![
                        Constant { dst: 4, bits: 4 },
                        Inline(Box::new(site)),
                        Numeric {
                            pc: 43,
                            op: ScalarOperation::Integer {
                                domain: IntegerType::I32,
                                op: IntegerBinaryOp::Sub,
                            },
                            dst: 6,
                            lhs: Slot(5),
                            rhs: Some(Immediate(1)),
                        },
                    ],
                    terminator: Return {
                        pc: 44,
                        value: JitSlot::Scalar(6),
                    },
                },
            ],
        }],
    );
    let args = [3, 4, 0];
    let (outcome, trace) = invoke_call(entry, &args, CallReply::Scalar(99), None);
    assert_eq!(outcome, (JIT_STATUS_OK, 99));
    assert_eq!(trace.calls, [(40, args)]);
    assert_eq!(trace.polls.sites, [instruction(40)]);

    // The same activation with no spare storage may substitute either
    // leaf. Its caller already owns every input, even at a nonzero offset.
    let current = |args: &[u64], reply, stop_at| {
        invoke_with_capacity(
            entry,
            args,
            reply,
            stop_at,
            JitCapacity::available(0, 0, [0, 0]),
        )
    };
    let (outcome, trace) = current(&args, CallReply::Scalar(99), None);
    assert_eq!(outcome, (JIT_STATUS_OK, 7));
    assert!(trace.calls.is_empty());
    assert_eq!(
        trace.polls.sites,
        if EXECUTION_CANCELLATION {
            vec![instruction(40)]
        } else {
            vec![]
        }
    );

    let called = instruction(42);
    let (outcome, trace) = current(&[3, 4, 5], CallReply::Scalar(99), Some(called));
    assert!(trace.calls.is_empty());
    if EXECUTION_CANCELLATION {
        assert_eq!(outcome, (JIT_STATUS_CANCELLED, UNWRITTEN));
        assert_eq!(trace.polls.sites, [called]);
        let (outcome, trace) = current(&[3, 4, 5], CallReply::Scalar(99), None);
        assert_eq!(outcome, (JIT_STATUS_OK, 6));
        assert!(trace.calls.is_empty());
        assert_eq!(trace.polls.sites, [called]);
    } else {
        assert_eq!(outcome, (JIT_STATUS_OK, 6));
        assert!(trace.polls.sites.is_empty());
    }

    // Overflow replays the unmodified snapshot. The callback alone polls
    // and owns the outcome, here a recognizable stand-in for the callee.
    let args = [i32::MAX as u64, 8, 5];
    let staged = [args[0], 4, args[2]];
    let (outcome, trace) = current(&args, CallReply::Scalar(99), None);
    assert_eq!(trace.calls, [(42, staged)]);
    assert_eq!(trace.polls.sites, [called]);
    assert_eq!(outcome, (JIT_STATUS_OK, 98));

    // The fast sum is at least MIN + 4. That bound cannot survive
    // the join with the original call's independent return value.
    let (outcome, trace) = current(&args, CallReply::Scalar(i32::MIN as u64), None);
    assert_eq!(trace.calls, [(42, staged)]);
    assert_eq!(trace.polls.sites, [called]);
    assert_eq!(
        outcome,
        (ScalarTrap::Overflow.status(43).unwrap(), UNWRITTEN)
    );
}

#[test]
fn compact_jit_direct_return_cannot_supply_a_faulting_callers_pc() {
    unsafe extern "C" fn unexpected_finish(_: *mut c_void, _: u64, _: u64) -> i32 {
        JIT_STATUS_ENGINE_FAULT
    }

    // The child must see the outer constant table even when its immediate
    // caller has no literals. A mismatch must use the original bridge.
    let leaf = JitBody {
        inherited: false,
        ssa: NativeSsa {
            homes: Box::new([Scalar(0), Root(0)]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![Bool],
        param_count: 1,
        ref_count: 0,
        refs: Box::new([SlotType::Value(Ty::builtin(BuiltinType::String))]),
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
            JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![Literal {
                    pc: 18,
                    owner: 42,
                    dst: 1,
                    index: 0,
                }],
                terminator: Return {
                    pc: 19,
                    value: JitSlot::Empty,
                },
            },
            JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![],
                terminator: Trap { pc: 23 },
            },
        ],
    };
    let site = DirectCall {
        slot: None,
        captures: None,
        pc: 3,
        target: 0,
        result: JitSlot::Empty,
        args: CallArgs {
            ref_base: 0,
            roots: 0,
            scalars: ScalarSnapshot {
                base: 1,
                first: 0,
                count: 1,
            },
        },
        deferred: false,
        ends: [1, 1],
        consumed: [1, 1],
        extents: [1, 1],
    };
    let parent = |banked| {
        let mut site = site.clone();
        if banked {
            site.args.ref_base = 2;
        }
        let value = u32::from(banked);
        let mut instructions = vec![
            Constant {
                dst: value,
                bits: 1,
            },
            Direct(Box::new(site)),
        ];
        if banked {
            // Child root zero is disjoint from parent root zero even
            // though its physical window is part of the same bank.
            instructions.push(CopyRoot { src: 0, dst: 2 });
        }
        JitBody {
            inherited: false,
            ssa: NativeSsa {
                local_roots: None,
                homes: if banked {
                    Box::new([Root(0), Scalar(0), Root(1)])
                } else {
                    Box::new([Scalar(0)])
                },
                operands: Box::new([value]),
                joins: Box::new([]),
            },
            overflow: Default::default(),
            slots: vec![Bool],
            param_count: 0,
            ref_count: usize::from(banked),
            refs: if banked { tag_slots(2) } else { Box::new([]) },
            outgoing_refs: 0,
            outgoing_scalars: 1,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions,
                terminator: Trap { pc: 5 },
            }],
        }
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(leaf), Some(parent(false)), Some(parent(true))],
            &CancellationToken::default(),
        )
        .unwrap();
    assert!(image.largest_frame() >= image.entry(0).unwrap().select(true).stack_bytes());
    let mut roots = [ptr::null_mut(); 3];
    let mut scalars = [0u64; 3];
    let mut sites = [u32::MAX; 2];
    let mut banks = JitBanks {
        sites: sites.as_mut_ptr(),
        roots: roots.as_mut_ptr(),
        scalars: scalars.as_mut_ptr(),
        staged: scalars.as_mut_ptr().wrapping_add(1),
        ..JitBanks::default()
    };
    let table = [1_u64, 0];
    // Runtime reaches this same child through its C adapter. Neither
    // a Unit success nor a trap supplies a scalar result.
    for (flag, expected, pc) in [
        (0, ScalarTrap::Trap.status(23).unwrap(), usize::MAX),
        (1, JIT_STATUS_OK, 19),
    ] {
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        ctx.constants = table.as_ptr().cast();
        ctx.constant_owner = 42;
        let mut out = UNWRITTEN;
        let child = image.entry(0).unwrap();
        // SAFETY: the table, input word and one writable root cover both arms.
        let actual = unsafe {
            child
                .select(false)
                .invoke(&mut ctx, [flag].as_ptr(), &mut out)
        };
        assert_eq!((actual, ctx.return_pc, out), (expected, pc, UNWRITTEN));
    }
    let held = ptr::without_provenance_mut(5);
    // Each lane must independently reject a shortfall, even when the
    // next lane can absorb its borrow. The last lane can wrap the word.
    for (caller, owner, [depth, machine, refs, slots], count, status) in [
        (1, 42, [0, 2, 1, 1], 0, JIT_STATUS_ENGINE_FAULT),
        (1, 42, [1, 0, 2, 1], 0, JIT_STATUS_ENGINE_FAULT),
        (1, 42, [1, 1, 0, 2], 0, JIT_STATUS_ENGINE_FAULT),
        (1, 42, [1, 1, 1, 0], 0, JIT_STATUS_ENGINE_FAULT),
        (1, 41, [1; 4], 0, JIT_STATUS_ENGINE_FAULT),
        (1, 42, [1; 4], 1, ScalarTrap::Trap.status(5).unwrap()),
        (2, 42, [1; 4], 1, ScalarTrap::Trap.status(5).unwrap()),
    ] {
        let entry = image.entry(caller).unwrap();
        roots = [held, ptr::null_mut(), ptr::null_mut()];
        banks.roots = roots.as_mut_ptr();
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        ctx.capacity = JitCapacity::available(depth, machine, [refs, slots]);
        ctx.constants = table.as_ptr().cast();
        ctx.constant_owner = owner;
        ctx.finish = Some(unexpected_finish);
        let mut out = UNWRITTEN;
        // SAFETY: the live image and table outlast the call. The child's
        // root, scalar and pending PC fit the supplied windows. No outer arguments or
        // collecting operations are involved and all helpers reject.
        let actual = unsafe { entry.select(true).invoke(&mut ctx, [].as_ptr(), &mut out) };
        assert_eq!(actual, status);
        assert_eq!(ctx.return_pc, usize::MAX);
        assert_eq!(out, UNWRITTEN);
        assert_eq!(ctx.direct_entries, counted_private(count));
        assert_eq!(banks.pending, 0);
        if caller == 2 {
            assert_eq!(roots[..2], [held, held]);
        }
        assert_eq!(sites[0], if count == 0 { u32::MAX } else { 3 });
    }
}

// Stop without publishing. This leaves the triggering child's live
// window untouched for inspection at the first Runtime boundary.
#[repr(C)]
#[derive(Default)]
struct Recovery {
    banks: JitBanks,
    argument: Option<(usize, u64)>,
    origin: Option<JitTrapOrigin>,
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
            inherited: false,
            ssa: NativeSsa {
                local_roots: None,
                homes: vec![Scalar(0); instructions.len() + 1].into_boxed_slice(),
                operands: if outgoing_scalars == 0 {
                    Box::new([])
                } else {
                    Box::new([0])
                },
                joins: Box::new([]),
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
    let call = |pc, target, words| {
        Direct(Box::new(DirectCall {
            slot: None,
            captures: None,
            pc,
            target,
            result: JitSlot::Scalar(2),
            args: CallArgs {
                ref_base: 0,
                roots: 0,
                scalars: ScalarSnapshot {
                    base: 1,
                    first: 0,
                    count: 1,
                },
            },
            deferred: false,
            ends: [0, words],
            consumed: [0, 1],
            extents: [0, words as u16],
        }))
    };
    // Both calls use the original argument after overwriting its home.
    let caller = |pc, target, words| {
        body(
            vec![Constant { dst: 1, bits: 0 }, call(pc, target, words)],
            1,
            pc + 2,
        )
    };
    let add = |pc, delta| Numeric {
        pc,
        op: ScalarOperation::Integer {
            domain: IntegerType::I32,
            op: IntegerBinaryOp::Add,
        },
        dst: 1,
        lhs: Slot(0),
        rhs: Some(Immediate(delta)),
    };
    // Only the innermost call expands. The first add can trap in
    // the machine child or the second inside its expansion. Neither
    // can publish a frame. The caller PC must still be 8 in both cases.
    let mut leaf = vec![add(13, 1)];
    // With no poll, admitting the middle caller also reserves its
    // terminal child. Zero spare machine frames still miss at word 3.
    let required = if EXECUTION_CANCELLATION { 2 } else { 1 };
    let mut probes = vec![(41, required), (i32::MAX, required), (41, required - 1)];
    let outgoing = usize::from(!EXECUTION_CANCELLATION);
    if !EXECUTION_CANCELLATION {
        leaf.extend([call(14, 3, 1), Copy { src: 1, dst: 3 }]);
        probes.push((i32::MAX - 1, required));
    }
    leaf.extend((leaf.len() as u32..=REGION_BUDGET as u32).map(|src| Copy { src, dst: src + 1 }));
    let leaf = body(leaf, outgoing, 17 + REGION_BUDGET);
    let inner = body(vec![add(21, 2)], 0, 22);
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[
                caller(3, 1, 2),
                caller(8, 2, 1 + outgoing as u32),
                leaf,
                inner,
            ],
            &CancellationToken::default(),
        )
        .unwrap();
    if !EXECUTION_CANCELLATION {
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
        assert_eq!(status, ScalarTrap::Overflow.status(21).unwrap());
        assert_eq!(
            JitTrapOrigin::decode(ctx.trap_origin),
            Some(JitTrapOrigin {
                body: 3,
                caller_pc: 14
            })
        );
        assert_eq!((ctx.return_pc, out), (usize::MAX, UNWRITTEN));
    }
    for (input, machine) in probes {
        let mut sites = [u32::MAX; 2];
        let mut scalars = [input as u64, 0, 0];
        let mut recovery = Recovery {
            origin: None,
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
            unexpected_poll,
            record_miss,
            unexpected_effect,
        );
        ctx.capacity = JitCapacity::available(1, machine, [0, 2]);
        ctx.finish = Some(record_trap);
        let mut out = UNWRITTEN;
        let entry = image.entry(0).unwrap();
        // SAFETY: one PC and the middle caller's window fit. The leaf
        // receives no publication space. Neither child reads roots.
        let status = unsafe {
            entry
                .select(true)
                .invoke(&mut ctx, scalars.as_ptr(), &mut out)
        };
        let banks = recovery.banks;
        if machine < required {
            // The exhausted edge recovers the evaluated argument,
            // even though its caller has since overwritten that home.
            let (pc, pending, first) = if EXECUTION_CANCELLATION {
                (8, 1, 3)
            } else {
                (3, 0, u32::MAX)
            };
            assert_eq!(ctx.direct_entries, counted_private(pending as u64));
            assert_eq!(recovery.argument, Some((pc, 41)));
            assert_eq!((banks.pending, sites), (pending, [first, u32::MAX]));
            assert_eq!(status, JIT_STATUS_ENGINE_FAULT);
            assert_eq!((ctx.return_pc, out), (usize::MAX, UNWRITTEN));
            continue;
        }
        assert_eq!(recovery.argument, None);
        assert_eq!(ctx.direct_entries, counted_private(2));
        if input != 41 {
            let (body, word) = if input == i32::MAX { (2, 13) } else { (3, 21) };
            assert_eq!(status, ScalarTrap::Overflow.status(word).unwrap());
            assert_eq!((ctx.return_pc, out), (usize::MAX, UNWRITTEN));
            assert_eq!((banks.pending, sites), (1, [3, u32::MAX]));
            assert_eq!(recovery.origin, Some(JitTrapOrigin { body, caller_pc: 8 }));
        } else {
            assert_eq!((status, ctx.return_pc, out), (JIT_STATUS_OK, 5, 42));
            assert_eq!((banks.pending, sites), (0, [3, u32::MAX]));
        }
    }
}

#[test]
fn after_a_wide_child_both_a_pending_trap_and_a_public_return_expose_precise_roots() {
    unsafe extern "C" fn back(_: *mut c_void, site: usize) -> i32 {
        if site == PollSite::ForLoopBackEdge(1).encode() {
            JIT_STATUS_OK
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }

    let call = |pc, target, bases: [u16; 2], locals: u16, outgoing: u16| {
        let words = locals + outgoing;
        let scalars = u16::from(matches!(target, 3 | 6));
        Direct(Box::new(DirectCall {
            slot: None,
            captures: None,
            pc,
            target,
            result: JitSlot::Empty,
            args: CallArgs {
                ref_base: bases[0],
                roots: 0,
                scalars: ScalarSnapshot {
                    base: bases[1],
                    first: 0,
                    count: 0,
                },
            },
            deferred: false,
            ends: [u32::from(words), scalars.into()],
            consumed: [u32::from(locals), scalars.into()],
            extents: [words, scalars],
        }))
    };
    let body = |local_refs, outgoing_refs, instructions, terminator| {
        Some(JitBody {
            inherited: false,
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
                poll: None,
            },
        },
        JitBlock {
            parameters: Default::default(),
            staged_entry: 33,
            instructions: vec![],
            terminator: Trap { pc: 17 },
        },
    ]);
    // With no required poll, the staged arm fails inside an expanded
    // Unit call. Its parent already has a pending frame. The failure
    // payload must survive even though no success value would be read.
    let nested = (!EXECUTION_CANCELLATION).then(|| {
        trapping.blocks[2].terminator = Branch {
            condition: Truthy(2),
            yes: 3,
            no: 4,
        };
        trapping.blocks.extend([
            JitBlock {
                parameters: Default::default(),
                staged_entry: 33,
                instructions: vec![call(15, 6, [2, 1], 0, 0)],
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
        child.ssa.homes = Box::new([Scalar(0)]);
        child
            .blocks
            .extend([Trap { pc: 21 }, done()].map(|terminator| JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![],
                terminator,
            }));
        child
    });
    let mut dirty = vec![StaticRoot {
        pc: 11,
        slot: Some(0),
        dst: 0,
    }];
    dirty.extend((1..40).map(|dst| CopyRoot { src: 0, dst }));
    let mut dirty = body(40, 0, dirty, done()).unwrap();
    dirty.ssa.homes = (0..40).map(Root).collect();
    let mut outer = body(33, 1, vec![call(3, 1, [33, 2], 1, 2)], done()).unwrap();
    outer.slots = vec![I32; 2];
    // The second iteration must copy the new root through the same header
    // that carries the index. Only the first iteration sees the ingress tag.
    let mut parameters = BlockParams::default();
    let mut joins = Vec::new();
    let predecessors = [0, BlockParams::ENTRY];
    parameters.push(&mut joins, &predecessors, 3, [8, 0]);
    parameters.push(&mut joins, &predecessors, 4, [7, 2]);
    outer.ssa = NativeSsa {
        local_roots: None,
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
        body(
            1,
            2,
            vec![call(5, 2, [1, 0], 40, 0), call(8, 3, [1, 0], 2, 38)],
            done(),
        ),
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
                call(4, 2, [1, 0], 40, 0),
            ],
            done(),
        ),
        body(0, 0, vec![call(2, 4, [0, 0], 1, 40)], done()),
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
        let expanded = !EXECUTION_CANCELLATION && second == held;
        let pc = if expanded { 21 } else { 17 };
        assert_eq!(status, ScalarTrap::Trap.status(pc).unwrap());
        assert_eq!(
            recovery.origin,
            expanded.then_some(JitTrapOrigin {
                body: 6,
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
    let mut fresh = [ptr::null_mut(); 41];
    fresh[0] = held;
    let mut site = u32::MAX;
    let mut renewal = Renewal {
        banks: JitBanks {
            sites: &mut site,
            roots: previous.as_mut_ptr(),
            static_roots: &held,
            ..JitBanks::default()
        },
        fresh: fresh.as_mut_ptr(),
    };
    let mut ctx = JitVmCtx::new(
        ptr::from_mut(&mut renewal).cast(),
        unexpected_poll,
        unexpected_call,
        renew,
    );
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
    assert_eq!(renewal.banks.pending, 0);
    assert_eq!(previous, [other; 41]);
    assert_eq!(fresh[0], held);
    assert_eq!(fresh[1..], [ptr::null_mut(); 40]);
}

fn buffer(element: Ty) -> Ty {
    let module = ModuleIdentity::new("kagari-alloc", ["buffer"]).unwrap();
    let declaration = DefinitionId::root(module)
        .and_then(|root| root.child(DefinitionKind::NativeType, "Buffer", 0))
        .unwrap();
    Ty::native_object(NominalTy {
        declaration,
        arguments: vec![element],
        associated_types: Default::default(),
    })
}

#[test]
fn installed_read_uses_no_frame_and_only_retires_roots_after_success() {
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            inherited: false,
            ssa: NativeSsa {
                local_roots: None,
                homes: Box::new([Scalar(0), Root(0), Root(32), Scalar(1)]),
                operands: Box::new([0, 2]),
                joins: Box::new([]),
            },
            overflow: Default::default(),
            slots: vec![U64, I32],
            param_count: 1,
            ref_count: 1,
            refs: vec![SlotType::Value(buffer(Ty::builtin(BuiltinType::I16))); 33]
                .into_boxed_slice(),
            outgoing_refs: 33,
            outgoing_scalars: 1,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![
                    // Read from the high local. Stage one root outside the
                    // actual argument to test full retirement.
                    CopyRoot { src: 1, dst: 2 },
                    StageRoot { src: 2, dst: 65 },
                    StageRoot { src: 2, dst: 33 },
                    Primitive {
                        pc: 3,
                        kind: InstalledOp::Scalar(ScalarPrimitive::Read(ArrayKind::I16), 3),
                        args: CallArgs {
                            ref_base: 33,
                            roots: 1,
                            scalars: ScalarSnapshot {
                                base: 2,
                                first: 0,
                                count: 1,
                            },
                        },
                    },
                ],
                terminator: Return {
                    pc: 5,
                    value: JitSlot::Scalar(3),
                },
            }],
        }],
    );
    let header = (2u64 << 32) | ((ArrayKind::I16 as u64) << 16) | (u64::from(heap::ARRAY) << 8);
    let mut object = [header, 0xff80_0001u64];
    let ptr = object.as_mut_ptr().cast();
    for (installed_primitives, index, expected) in [
        (0, 1, (JIT_STATUS_ENGINE_FAULT, UNWRITTEN)),
        (1, (1u64 << 32) + 1, (JIT_STATUS_ENGINE_FAULT, UNWRITTEN)),
        (1, 1, (JIT_STATUS_OK, (-128i64) as u64)),
    ] {
        let mut roots = [ptr::null_mut(); 66];
        roots[0] = ptr;
        let mut scalars = [index, 0, UNWRITTEN];
        let mut banks = JitBanks {
            sites: ptr::null_mut(),
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
            ..JitBanks::default()
        };
        let mut context = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        context.installed_primitives = installed_primitives;
        assert_eq!(invoke_native(entry, &[index], context), expected);
        let staged = if expected.0 == JIT_STATUS_OK {
            ptr::null_mut()
        } else {
            // A cold call receives both arguments, including the high bits.
            assert_eq!(scalars[2], index);
            ptr
        };
        assert_eq!(roots[0], ptr);
        assert_eq!(roots[1..32], [ptr::null_mut(); 31]);
        assert_eq!(roots[32..34], [ptr, staged]);
        assert_eq!(roots[34..65], [ptr::null_mut(); 31]);
        assert_eq!(roots[65], staged);
    }
}

#[test]
fn installed_buffer_checks_retention_before_committing_a_reference() {
    let mut owner = host_module();
    let element = Ty::array(Box::new(Ty::builtin(BuiltinType::String)));
    let [entry] = compile(
        &mut owner,
        [JitBody {
            inherited: false,
            ssa: NativeSsa {
                local_roots: None,
                homes: Box::new([Scalar(0), Root(0), Root(1)]),
                operands: Box::new([0, 1, 2]),
                joins: Box::new([]),
            },
            overflow: Default::default(),
            slots: vec![U64],
            param_count: 1,
            ref_count: 2,
            refs: Box::new([
                SlotType::Value(buffer(element.clone())),
                SlotType::Value(element),
            ]),
            outgoing_refs: 2,
            outgoing_scalars: 1,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![
                    StageRoot { src: 1, dst: 2 },
                    StageRoot { src: 2, dst: 3 },
                    Primitive {
                        pc: 3,
                        kind: InstalledOp::Write(ArrayKind::Ref),
                        args: CallArgs {
                            ref_base: 2,
                            roots: 2,
                            scalars: ScalarSnapshot {
                                base: 1,
                                first: 0,
                                count: 1,
                            },
                        },
                    },
                ],
                terminator: Return {
                    pc: 5,
                    value: JitSlot::Scalar(0),
                },
            }],
        }],
    );
    let header = ((ArrayKind::Ref as u64) << 16) | (u64::from(heap::ARRAY) << 8);
    let mut empty = header;
    let child = ptr::from_mut(&mut empty).cast::<c_void>();
    for clear in [false, true] {
        let mut object = [header | (1u64 << 32), 0];
        let receiver = object.as_mut_ptr().cast();
        let mut roots = [receiver, child, ptr::null_mut(), ptr::null_mut()];
        let mut scalars = [0, UNWRITTEN];
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
            ..JitBanks::default()
        };
        let mut context = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        context.installed_primitives = 1;
        context.no_host_handles = u8::from(clear);
        let result = invoke_native(entry, &[0], context);
        if clear {
            assert_eq!(result, (JIT_STATUS_OK, 0));
            assert_eq!(object[1], child.addr() as u64);
            assert_eq!(roots[2..], [ptr::null_mut(); 2]);
        } else {
            // Even on a hit for all other guards the canonical adapter must
            // see both original inputs and an unchanged destination.
            assert_eq!(result, (JIT_STATUS_ENGINE_FAULT, UNWRITTEN));
            assert_eq!(object[1], 0);
            assert_eq!(scalars[1], 0);
            assert_eq!(roots[2..], [receiver, child]);
        }
    }
}

#[test]
fn enum_ordinal_uses_the_exact_carrier_without_a_payload_test() {
    // Source match emits variant tests. A verified source-free caller may
    // instead request the u32 ordinal without selecting any variant first.
    let mut owner = host_module();
    let module = DefinitionId::root(ModuleIdentity::new("test", ["tags"]).unwrap()).unwrap();
    let [direct, boxed, scalar] = compile(
        &mut owner,
        [
            ("Direct", TagStorage::Direct(1)),
            ("Boxed", TagStorage::Header),
            ("Scalar", TagStorage::Immediate),
        ]
        .map(|(name, storage)| JitBody {
            inherited: false,
            ssa: NativeSsa {
                homes: Box::new([Root(0), Scalar(0)]),
                ..NativeSsa::default()
            },
            overflow: Default::default(),
            slots: vec![I64],
            param_count: 0,
            ref_count: 1,
            refs: Box::new([SlotType::Value(Ty::enumeration(NominalTy {
                declaration: module.child(DefinitionKind::Enum, name, 0).unwrap(),
                arguments: Vec::new(),
                associated_types: Default::default(),
            }))]),
            outgoing_refs: 0,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![Enum {
                    pc: 2,
                    dst: 1,
                    operation: EnumOp::Tag {
                        receiver: 0,
                        storage,
                        expected: None,
                    },
                }],
                terminator: Return {
                    pc: 3,
                    value: JitSlot::Scalar(1),
                },
            }],
        }),
    );
    // A direct object's header carries a struct epoch, independent of
    // the ordinal. The signed payload of the scalar must not enter its tag.
    let mut object = [(1_u64 << 48) | (7 << 16) | u64::from(heap::STRUCT), 17];
    let mut payload = [(1_u64 << 48) | (3 << 16), 17];
    for (entry, mut root, ordinal) in [
        (direct, object.as_mut_ptr().cast(), 1),
        (direct, ptr::without_provenance_mut(9), 2),
        (boxed, payload.as_mut_ptr().cast(), 3),
        (boxed, ptr::without_provenance_mut(1), 0),
        // A forwarded Err(-1) can still be immediate in a boxed application.
        (boxed, ptr::without_provenance_mut(0xffff_ffff_8000_0007), 1),
        (
            scalar,
            ptr::without_provenance_mut(0xffff_ffff_8000_0007),
            1,
        ),
    ] {
        let mut banks = JitBanks {
            roots: ptr::from_mut(&mut root),
            ..JitBanks::default()
        };
        let ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        assert_eq!(invoke_native(entry, &[], ctx), (JIT_STATUS_OK, ordinal));
    }
}
