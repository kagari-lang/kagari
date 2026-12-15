use super::*;
use kagari_exec::{
    heap::{self, ArrayKind},
    inline::{Input, Right, ScalarExpr, Step},
    jit::{
        DirectCall, EnumOp, InlineArgs, InlineBody, InlineCall, InstalledOp,
        JitInstruction::{Direct, Enum, Inline, Literal, Primitive},
        ScalarPrimitive, TagStorage,
    },
};

#[test]
fn compact_jit_scalar_leaf_polls_once_on_the_selected_route() {
    let mut sources = [0; InlineCall::MAX_ARGS];
    sources[..3].copy_from_slice(&[0, 1, 2]);
    let site = InlineCall {
        pc: 42,
        args: InlineArgs::Snapshot { sources, count: 3 },
        depth: 1,
        slots: 3,
        body: InlineBody::Scalar {
            result: 0,
            value: ScalarExpr::Single(Step::Numeric {
                op: ScalarOperation::Integer {
                    domain: IntegerType::I32,
                    op: IntegerBinaryOp::Add,
                },
                lhs: Input::Param(0),
                rhs: Some(Right::Input(Input::Param(1))),
            }),
        },
    };
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            overflow: Default::default(),
            slots: vec![I32; 3],
            param_count: 3,
            local_refs: 0,
            outgoing_refs: 0,
            outgoing_scalars: 3,
            blocks: vec![JitBlock {
                instructions: vec![
                    Constant { dst: 1, bits: 4 },
                    Inline(Box::new(site)),
                    Numeric {
                        pc: 43,
                        op: ScalarOperation::Integer {
                            domain: IntegerType::I32,
                            op: IntegerBinaryOp::Sub,
                        },
                        dst: 0,
                        lhs: Slot(0),
                        rhs: Some(Immediate(1)),
                    },
                ],
                terminator: Return {
                    pc: 44,
                    value: JitSlot::Scalar(0),
                },
            }],
        }],
    );
    let called = instruction(42);
    let (outcome, trace) = invoke_call(entry, &[3, 4, 5], CallReply::Scalar(99), Some(called));
    assert!(trace.calls.is_empty());
    if EXECUTION_CANCELLATION {
        assert_eq!(outcome, (JIT_STATUS_CANCELLED, UNWRITTEN));
        assert_eq!(trace.polls.sites, [called]);
        let (outcome, trace) = invoke_call(entry, &[3, 4, 5], CallReply::Scalar(99), None);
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
    let (outcome, trace) = invoke_call(entry, &args, CallReply::Scalar(99), None);
    assert_eq!(trace.calls, [(42, staged)]);
    assert_eq!(trace.polls.sites, [called]);
    assert_eq!(outcome, (JIT_STATUS_OK, 98));

    // The fast sum is at least MIN + 4. That bound cannot survive
    // the join with the original call's independent return value.
    let (outcome, trace) = invoke_call(entry, &args, CallReply::Scalar(i32::MIN as u64), None);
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
        overflow: Default::default(),
        slots: vec![Bool],
        param_count: 1,
        local_refs: 1,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![
            JitBlock {
                instructions: vec![],
                terminator: Branch {
                    condition: Truthy(0),
                    yes: 1,
                    no: 2,
                },
            },
            JitBlock {
                instructions: vec![Literal {
                    owner: 42,
                    dst: 0,
                    index: 0,
                }],
                terminator: Return {
                    pc: 19,
                    value: JitSlot::Empty,
                },
            },
            JitBlock {
                instructions: vec![],
                terminator: Trap { pc: 23 },
            },
        ],
    };
    let site = DirectCall {
        captures: None,
        pc: 3,
        target: 0,
        result: JitSlot::Empty,
        snapshot: Some(0),
        sources: Box::new([0]),
        bases: [0, 1],
        params: [0, 1],
        ends: [1, 1],
        consumed: [1, 1],
        extents: [1, 1],
    };
    let parent = |banked| {
        let mut site = site.clone();
        if banked {
            site.snapshot = None;
            site.bases[0] = 2;
        }
        let mut instructions = vec![Constant { dst: 0, bits: 1 }, Direct(Box::new(site))];
        if banked {
            // Child root zero is disjoint from parent root zero even
            // though its physical window is part of the same bank.
            instructions.push(CopyRoot { src: 0, dst: 1 });
        }
        JitBody {
            overflow: Default::default(),
            slots: vec![Bool],
            param_count: 0,
            local_refs: if banked { 2 } else { 0 },
            outgoing_refs: 0,
            outgoing_scalars: 1,
            blocks: vec![JitBlock {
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
    assert!(image.largest_frame() >= image.entry(0).unwrap().stack_bytes());
    let mut roots = [ptr::null_mut(); 3];
    let mut scalars = [0u64; 3];
    let mut sites = [u32::MAX; 2];
    let mut banks = JitBanks {
        sites: sites.as_mut_ptr(),
        roots: roots.as_mut_ptr(),
        scalars: scalars.as_mut_ptr(),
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
        let actual = unsafe { child.invoke(&mut ctx, [flag].as_ptr(), &mut out) };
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
        let actual = unsafe { entry.invoke(&mut ctx, [].as_ptr(), &mut out) };
        assert_eq!(actual, status);
        assert_eq!(ctx.return_pc, usize::MAX);
        assert_eq!(out, UNWRITTEN);
        assert_eq!(ctx.direct_entries, count);
        assert_eq!(banks.pending, 0);
        if caller == 2 {
            assert_eq!(roots[..2], [held, held]);
        }
        assert_eq!(sites[0], if count == 0 { u32::MAX } else { 3 });
    }
}

#[test]
fn pending_trap_exposes_initialized_roots_after_a_wider_sibling_returns() {
    // Stop without publishing. This leaves the triggering child's live
    // window untouched for inspection at the first Runtime boundary.
    unsafe extern "C" fn stop(_: *mut c_void, control: u64, _: u64) -> i32 {
        let status = (control >> 32) as i32;
        if ScalarTrap::from_status(status).is_some() {
            status
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }

    unsafe extern "C" fn back(_: *mut c_void, site: usize) -> i32 {
        if site == PollSite::ForLoopBackEdge(1).encode() {
            JIT_STATUS_OK
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }

    let call = |pc, target, bases, locals: u8, outgoing: u8| {
        let words = locals + outgoing;
        Direct(Box::new(DirectCall {
            captures: None,
            pc,
            target,
            result: JitSlot::Empty,
            snapshot: None,
            sources: Box::new([]),
            bases,
            params: [0, 0],
            ends: [u32::from(words), 0],
            consumed: [u32::from(locals), 0],
            extents: [words, 0],
        }))
    };
    let body = |local_refs, outgoing_refs, instructions, terminator| {
        Some(JitBody {
            overflow: Default::default(),
            slots: vec![],
            param_count: 0,
            local_refs,
            outgoing_refs,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                instructions,
                terminator,
            }],
        })
    };
    let done = || Return {
        pc: 18,
        value: JitSlot::Empty,
    };
    // Both loop destinations must be visible at the grandchild trap,
    // including one beyond the private call bank limit. The middle
    // frame owns local 33 and the next two outgoing slots. Its first
    // child dirties [34, 38). Its second needs that whole window clean.
    let mut dirty = vec![StaticRoot {
        pc: 11,
        slot: 0,
        dst: 0,
    }];
    dirty.extend((1..4).map(|dst| CopyRoot { src: 0, dst }));
    let mut outer = body(33, 1, vec![call(3, 1, [33, 2], 1, 2)], done()).unwrap();
    outer.slots = vec![I32; 2];
    outer.param_count = 2;
    outer.blocks.insert(
        0,
        JitBlock {
            instructions: vec![CopyRoot { src: 0, dst: 32 }, CopyRoot { src: 32, dst: 1 }],
            terminator: ForLoop {
                predicate: LoopPredicate::Less,
                pc: 1,
                index: 0,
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
            vec![call(5, 2, [1, 0], 4, 0), call(8, 3, [1, 0], 2, 2)],
            done(),
        ),
        body(4, 0, dirty, done()),
        body(2, 2, vec![], Trap { pc: 17 }),
    ];
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&bodies, &CancellationToken::default())
        .unwrap();
    let held = ptr::without_provenance_mut(5);
    let mut roots = [ptr::null_mut(); 38];
    roots[0] = held;
    let mut scalars = [0; 2];
    let mut sites = [u32::MAX; 2];
    let mut banks = JitBanks {
        sites: sites.as_mut_ptr(),
        roots: roots.as_mut_ptr(),
        scalars: scalars.as_mut_ptr(),
        static_roots: ptr::from_ref(&held),
        ..JitBanks::default()
    };

    let mut ctx = JitVmCtx::new(
        ptr::from_mut(&mut banks).cast(),
        back,
        unexpected_call,
        unexpected_effect,
    );
    ctx.capacity = JitCapacity::available(2, 2, [5, 0]);
    ctx.finish = Some(stop);
    let mut out = UNWRITTEN;
    let entry = image.entry(0).unwrap();
    // SAFETY: both admitted call levels fit. The outer scalar pair, all
    // root words and static cell live through this non-collecting invocation.
    let status = unsafe { entry.invoke(&mut ctx, [0, 2].as_ptr(), &mut out) };
    assert_eq!(status, ScalarTrap::Trap.status(17).unwrap());
    assert_eq!(ctx.direct_entries, 3);
    assert_eq!(sites, [3, 8]);
    assert_eq!(banks.pending, 2);
    assert_eq!(banks.roots, roots.as_mut_ptr().wrapping_add(34));
    assert_eq!(roots[..2], [held, held]);
    assert_eq!(roots[2..32], [ptr::null_mut(); 30]);
    assert_eq!(roots[32], held);
    assert_eq!(roots[33..], [ptr::null_mut(); 5]);
}

#[test]
fn installed_read_uses_no_frame_and_only_retires_roots_after_success() {
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            overflow: Default::default(),
            slots: vec![U64, I32],
            param_count: 1,
            local_refs: 33,
            outgoing_refs: 3,
            outgoing_scalars: 1,
            blocks: vec![JitBlock {
                instructions: vec![
                    // Use a wide local bank with an unstaged last slot. Stage a
                    // root outside the actual argument to test full retirement.
                    CopyRoot { src: 32, dst: 35 },
                    StageBank { dst: 2, src: 0 },
                    CopyRoot { src: 32, dst: 33 },
                    Primitive {
                        pc: 3,
                        kind: InstalledOp::Scalar(ScalarPrimitive::Read(ArrayKind::I16), 1),
                        receiver: 33,
                        scalar_base: 2,
                    },
                ],
                terminator: Return {
                    pc: 5,
                    value: JitSlot::Scalar(1),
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
        let mut roots = [ptr::null_mut(); 36];
        roots[32] = ptr;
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
        assert_eq!(roots[32..], [ptr, staged, ptr::null_mut(), staged]);
    }
}

#[test]
fn enum_ordinal_uses_the_exact_carrier_without_a_payload_test() {
    // Source match emits variant tests. A verified source-free caller may
    // instead request the u32 ordinal without selecting any variant first.
    let mut owner = host_module();
    let [direct, boxed, scalar] = compile(
        &mut owner,
        [
            TagStorage::Direct(1),
            TagStorage::Header,
            TagStorage::Immediate,
        ]
        .map(|storage| JitBody {
            overflow: Default::default(),
            slots: vec![I64],
            param_count: 0,
            local_refs: 1,
            outgoing_refs: 0,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                instructions: vec![Enum {
                    pc: 2,
                    dst: 0,
                    operation: EnumOp::Tag {
                        receiver: 0,
                        storage,
                        expected: None,
                    },
                }],
                terminator: Return {
                    pc: 3,
                    value: JitSlot::Scalar(0),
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
