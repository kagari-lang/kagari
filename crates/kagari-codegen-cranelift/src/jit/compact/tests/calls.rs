//! Snapshot, bank renewal and restart behavior at the callback ABI.
use super::*;
use kagari_exec::jit::{
    CallSite, Constructor, ConstructorKind, DirectCall, EdgeArgument,
    JitInstruction::{Call, Construct, Direct},
    ScalarTerminator::Select,
    ScalarValue, Selection,
};

#[repr(C)]
struct EffectTrace {
    banks: JitBanks,
    next: *mut u64,
    visits: Vec<(usize, [u64; 2])>,
    stop_at: Option<usize>,
    reply: u64,
}

unsafe extern "C" fn trace_effect(runtime: *mut c_void, pc: usize) -> i32 {
    // SAFETY: this test lends one trace and two disjoint, initialized
    // two-slot scalar windows for the complete native invocation.
    let trace = unsafe { &mut *runtime.cast::<EffectTrace>() };
    let values = unsafe { trace.banks.scalars.cast::<[u64; 2]>().read() };
    trace.visits.push((pc, values));
    if trace.stop_at == Some(pc) {
        return JIT_STATUS_CANCELLED;
    }
    if pc == 10 {
        trace.banks.scalars = trace.next;
        // SAFETY: slot one is the projected output in the refreshed bank.
        unsafe { trace.next.add(1).write(trace.reply) };
    }
    JIT_STATUS_OK
}

#[repr(C)]
struct BankTrace {
    banks: JitBanks,
    next: JitBanks,
    trace: CallTrace,
}

unsafe extern "C" fn trace_banked_call(
    runtime: *mut c_void,
    pc: usize,
    args: *const u64,
    out: *mut u64,
) -> i32 {
    if !args.is_null() {
        return JIT_STATUS_ENGINE_FAULT;
    }
    // SAFETY: the banked call test supplies exclusive trace state; the call ABI
    // supplies the writable result word.
    let state = unsafe { &mut *runtime.cast::<BankTrace>() };
    mem::swap(&mut state.banks, &mut state.next);
    // SAFETY: this callback owns the result slot through return.
    unsafe { state.trace.respond(pc, out) }
}

#[test]
fn compact_jit_calls_use_the_staged_window_without_a_return_helper() {
    let mut owner = host_module();
    let call_pc = 37;
    let pair_pc = 46;
    let edge = |from, to, parameter, value| EdgeArgument {
        from,
        to,
        parameter,
        value,
    };
    let stage = |pc, value, src| Stage { pc, value, src };
    let consume = |pc: usize, target, first, base| JitBlock {
        staged_entry: 0,
        instructions: vec![
            // Neither integer can be reconstructed from the current locals.
            Constant { dst: 0, bits: 19 },
            Constant { dst: 3, bits: 20 },
            Call(CallSite {
                pc: pc as u32,
                target: CallTarget::Native(target),
                args: CallArgs {
                    ref_base: 0,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        base,
                        first,
                        count: 3,
                    },
                },
                self_tail: false,
                result: JitSlot::Scalar(1),
            }),
        ],
        terminator: Return {
            pc: pc + 4,
            value: JitSlot::Scalar(1),
        },
    };
    let [entry] = compile(
        &mut owner,
        [JitBody {
            arguments: Some(Box::new(ScalarArguments {
                values: [I32, I32, I32, I32, F64, Bool, I32, I32, I32]
                    .map(ScalarValue::Captured)
                    .into(),
                // Block 5 consumes the last three words of [i, j, f, b].
                // Block 6 needs both integers, staged in opposite orders.
                transfers: vec![
                    edge(1, 5, 6, 1),
                    edge(2, 5, 6, 2),
                    edge(2, 6, 7, 3),
                    edge(2, 6, 8, 2),
                    edge(3, 6, 7, 0),
                    edge(3, 6, 8, 1),
                    edge(4, 5, 6, 1),
                ],
                operands: vec![6, 4, 5, 7, 8, 4],
            })),
            overflow: Default::default(),
            slots: vec![I32, F64, Bool, I32],
            param_count: 3,
            local_refs: 0,
            outgoing_refs: 0,
            outgoing_scalars: 4,
            blocks: vec![
                JitBlock {
                    staged_entry: 0,
                    instructions: vec![
                        Constant { dst: 3, bits: 23 },
                        stage(10, 4, 1),
                        stage(11, 5, 2),
                    ],
                    terminator: Branch {
                        condition: Truthy(2),
                        yes: 1,
                        no: 2,
                    },
                },
                JitBlock {
                    staged_entry: 0,
                    instructions: vec![stage(13, 0, 3), stage(14, 1, 0)],
                    // A hit overwrites the selector after staging it.
                    terminator: Select(Box::new(Selection {
                        slot: 0,
                        low: -17,
                        dst: [0, 0],
                        target: 5,
                        default: 3,
                        site: (0, 15),
                        values: Box::new([11, 12, 13, 13]),
                    })),
                },
                JitBlock {
                    staged_entry: 0,
                    instructions: vec![stage(24, 2, 3), stage(25, 3, 0)],
                    terminator: Branch {
                        condition: LessI32 {
                            lhs: 0,
                            rhs: Immediate(0),
                        },
                        yes: 5,
                        no: 6,
                    },
                },
                JitBlock {
                    staged_entry: 0,
                    instructions: vec![],
                    // Both residual keys use the same projected edge.
                    terminator: Switch {
                        slot: 0,
                        cases: vec![(8, 6), (9, 6)],
                        default: 4,
                    },
                },
                JitBlock {
                    staged_entry: 0,
                    instructions: vec![Constant { dst: 0, bits: 13 }],
                    terminator: Jump {
                        target: 5,
                        poll: None,
                    },
                },
                consume(call_pc, 0, 0, 5),
                consume(pair_pc, 1, 3, 4),
            ],
        }],
    );
    let args = [(-17i64) as u64, 7.5f64.to_bits(), 1];
    let result = (-0.0f64).to_bits();
    let called = instruction(call_pc);
    let returned = instruction(call_pc + 4);

    let f = args[1];
    for (input, pc, expected) in [
        (args, call_pc, args),
        ([args[0], f, 0], call_pc, [23, f, 0]),
        ([8, f, 0], pair_pc, [8, 23, f]),
        ([8, f, 1], pair_pc, [23, 8, f]),
        ([9, f, 1], pair_pc, [23, 9, f]),
        ([10, f, 1], call_pc, [10, f, 1]),
    ] {
        let (outcome, trace) = invoke_call(entry, &input, CallReply::Scalar(result), None);
        assert_eq!(outcome, (JIT_STATUS_OK, result));
        assert_eq!(trace.calls, [(pc, expected)]);
        assert_eq!(trace.polls.sites, [instruction(pc)]);
    }

    let (outcome, trace) = invoke_call(entry, &args, CallReply::Scalar(result), Some(called));
    assert_eq!(
        outcome,
        if EXECUTION_CANCELLATION {
            (JIT_STATUS_CANCELLED, UNWRITTEN)
        } else {
            (JIT_STATUS_OK, result)
        }
    );
    assert_eq!(trace.calls, [(call_pc, args)]);
    assert_eq!(trace.polls.sites, [called]);

    let (outcome, trace) = invoke_call(entry, &args, CallReply::Scalar(result), Some(returned));
    assert_eq!(outcome, (JIT_STATUS_OK, result));
    assert_eq!(trace.calls, [(call_pc, args)]);
    assert_eq!(trace.polls.sites, [called]);
}

#[test]
fn compact_jit_effects_recover_typed_results_from_the_renewed_bank() {
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            arguments: None,
            overflow: Default::default(),
            slots: vec![I32, F32],
            param_count: 2,
            local_refs: 1,
            outgoing_refs: 0,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                staged_entry: 0,
                instructions: vec![
                    Effect {
                        pc: 10,
                        inputs: [Some(0), Some(1)],
                        output: Some(1),
                    },
                    Effect {
                        pc: 20,
                        inputs: [None, Some(1)],
                        output: None,
                    },
                    // Without relocation there is no static bank to dereference.
                    StaticRoot {
                        pc: 21,
                        slot: None,
                        dst: 0,
                    },
                ],
                terminator: Return {
                    pc: 30,
                    value: JitSlot::Root(0),
                },
            }],
        }],
    );
    let args = [(-17i64) as u64, u64::from((-1.5f32).to_bits())];
    let result = u64::from((-0.0f32).to_bits());
    let expected = [
        (10, args),
        (20, [UNWRITTEN, result]),
        (21, [UNWRITTEN, result]),
    ];
    let run = |stop_at| {
        let mut old = [0u64; 2];
        let mut roots = [ptr::without_provenance_mut(1)];
        let mut new = [UNWRITTEN; 2];
        let mut trace = EffectTrace {
            banks: JitBanks {
                sites: ptr::null_mut(),
                roots: roots.as_mut_ptr(),
                scalars: old.as_mut_ptr(),
                ..JitBanks::default()
            },
            next: new.as_mut_ptr(),
            visits: Vec::new(),
            stop_at,
            reply: result,
        };
        let context = JitVmCtx::new(
            ptr::from_mut(&mut trace).cast(),
            unexpected_poll,
            unexpected_call,
            trace_effect,
        );
        let outcome = invoke_native(entry, &args, context);
        assert_eq!(old, args);
        (outcome, trace.visits)
    };
    let (outcome, visits) = run(None);
    assert_eq!(outcome, (JIT_STATUS_OK, UNWRITTEN));
    assert_eq!(visits, expected);

    let (outcome, visits) = run(Some(10));
    assert_eq!(outcome, (JIT_STATUS_CANCELLED, UNWRITTEN));
    assert_eq!(visits, expected[..1]);

    let (outcome, visits) = run(Some(30));
    assert_eq!(outcome, (JIT_STATUS_OK, UNWRITTEN));
    assert_eq!(visits, expected);
}

#[test]
fn compact_jit_banked_calls_signal_runtime_staging_and_do_not_restart() {
    unsafe extern "C" fn back(_: *mut c_void, site: usize) -> i32 {
        if site == PollSite::ForLoopBackEdge(10).encode() {
            JIT_STATUS_OK
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }

    unsafe extern "C" fn consume(runtime: *mut c_void, pc: usize) -> i32 {
        // SAFETY: the same trace stays live through the renewed bank borrow.
        let trace = unsafe { &mut *runtime.cast::<BankTrace>() };
        trace.trace.polls.record(instruction(pc))
    }

    let body = |mut call: Vec<_>| JitBody {
        arguments: Some(Box::new(ScalarArguments {
            values: vec![ScalarValue::Local(2), ScalarValue::Local(2)],
            operands: vec![0, 1],
            transfers: vec![],
        })),
        overflow: Default::default(),
        slots: vec![I32, I32, F64],
        param_count: 2,
        local_refs: 3,
        outgoing_refs: 2,
        outgoing_scalars: 1,
        blocks: vec![
            JitBlock {
                staged_entry: 0,
                instructions: vec![
                    StaticRoot {
                        pc: 9,
                        slot: Some(1),
                        dst: 1,
                    },
                    CopyRoot { src: 1, dst: 2 },
                ],
                terminator: ForLoop {
                    predicate: LoopPredicate::Less,
                    pc: 10,
                    index: 0,
                    limit: 1,
                    step: 1,
                    back: 0,
                    exit: 1,
                },
            },
            JitBlock {
                staged_entry: 0,
                instructions: {
                    call.extend([
                        StaticRoot {
                            pc: 13,
                            slot: Some(1),
                            dst: 1,
                        },
                        // Snapshot the renewed loop destination before replacing it.
                        CopyRoot { src: 2, dst: 4 },
                        CopyRoot { src: 1, dst: 2 },
                        CopyRoot { src: 0, dst: 3 },
                        // Only an actual consumer exposes this word to Runtime.
                        Construct(Constructor {
                            pc: 14,
                            dst: 0,
                            kind: ConstructorKind::Tuple,
                            args: CallArgs {
                                ref_base: 3,
                                roots: 2,
                                scalars: ScalarSnapshot {
                                    first: 1,
                                    base: 3,
                                    count: 1,
                                },
                            },
                            requires_host_check: true,
                        }),
                    ]);
                    call
                },
                terminator: Return {
                    pc: 15,
                    value: JitSlot::Scalar(2),
                },
            },
        ],
    };
    let args = CallArgs {
        ref_base: 3,
        roots: 2,
        scalars: ScalarSnapshot {
            base: 3,
            first: 0,
            count: 1,
        },
    };
    let native = body(vec![
        CopyRoot { src: 0, dst: 3 },
        CopyRoot { src: 2, dst: 4 },
        Constant { dst: 2, bits: 31 },
        Call(CallSite {
            pc: 12,
            target: CallTarget::Native(0),
            args,
            self_tail: false,
            result: JitSlot::Scalar(2),
        }),
    ]);
    // The sparse batch has no private entry for the exact target. Replay
    // both banks, including the deferred copy from the loop, at PC 12.
    let missing = body(vec![
        Constant { dst: 2, bits: 31 },
        Direct(Box::new(DirectCall {
            pc: 12,
            target: 2,
            captures: None,
            args,
            sources: Box::new([0, 2]),
            ends: [2, 1],
            consumed: [2, 1],
            extents: [2, 1],
            result: JitSlot::Scalar(2),
        })),
    ]);
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(native), Some(missing), None],
            &CancellationToken::default(),
        )
        .unwrap();

    let result = (-0.0f64).to_bits();
    let run = |index, reply, success| {
        let entry = image.entry(index).unwrap();
        // Read an inline static before staging. The callback changes
        // the local, outgoing and static bases at the same time.
        let a = ptr::without_provenance_mut(1);
        let b = ptr::without_provenance_mut(5);
        let none = ptr::null_mut();
        let old_static = [none, b];
        let new_static = [none, a];
        let mut roots = [a, none, none, none, none];
        let mut scalars = [0; 4];
        let c = ptr::without_provenance_mut(9);
        let mut moved = [b, none, c, none, none];
        let mut grown = [0; 4];
        let mut trace = BankTrace {
            banks: JitBanks {
                sites: ptr::null_mut(),
                static_roots: old_static.as_ptr(),
                roots: roots.as_mut_ptr(),
                scalars: scalars.as_mut_ptr(),
                ..JitBanks::default()
            },
            next: JitBanks {
                sites: ptr::null_mut(),
                static_roots: new_static.as_ptr(),
                roots: moved.as_mut_ptr(),
                scalars: grown.as_mut_ptr(),
                ..JitBanks::default()
            },
            trace: CallTrace {
                polls: PollTrace {
                    sites: Vec::new(),
                    stop_at: None,
                },
                calls: Vec::new(),
                reply,
            },
        };
        let mut context = JitVmCtx::new(
            ptr::from_mut(&mut trace).cast(),
            back,
            trace_banked_call,
            consume,
        );
        let mut out = UNWRITTEN;
        // SAFETY: the linked image, both complete bank sets and trace
        // outlive the invocation. Inline roots are only copied.
        let status = unsafe { entry.invoke(&mut context, [0, 2].as_ptr(), &mut out) };
        assert_eq!(context.return_pc, if success { 15 } else { usize::MAX });
        assert_eq!(roots, [a, b, b, a, b]);
        assert_eq!(scalars, [0, 0, 0, 31]);
        assert_eq!(
            moved,
            if success {
                [b, a, a, b, c]
            } else {
                [b, none, c, none, none]
            }
        );
        assert_eq!(grown, [0, 0, 0, if success { result } else { 0 }]);
        ((status, out), trace.trace.polls.sites)
    };
    for index in [0, 1] {
        assert_eq!(
            run(index, CallReply::Scalar(result), true),
            (
                (JIT_STATUS_OK, result),
                vec![instruction(12), instruction(14)]
            )
        );
        assert_eq!(
            run(index, CallReply::Tail, false),
            ((JIT_STATUS_TAIL, UNWRITTEN), vec![instruction(12)])
        );
    }
}

#[test]
fn compact_jit_self_tail_restarts_from_the_parallel_snapshot_without_an_extra_poll() {
    let mut owner = host_module();
    let call_pc = 47;
    let fallback_pc = 50;
    let base_pc = 53;
    let [entry] = compile(
        &mut owner,
        [JitBody {
            arguments: Some(Box::new(ScalarArguments {
                values: [F64, F64, I32].map(ScalarValue::Captured).into(),
                transfers: vec![],
                operands: vec![0, 1, 2],
            })),
            overflow: Default::default(),
            slots: vec![F64, F64, I32],
            param_count: 3,
            local_refs: 0,
            outgoing_refs: 0,
            outgoing_scalars: 3,
            blocks: vec![
                JitBlock {
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Branch {
                        condition: LessI32 {
                            lhs: 2,
                            rhs: Immediate(1),
                        },
                        yes: 2,
                        no: 1,
                    },
                },
                JitBlock {
                    staged_entry: 0,
                    instructions: vec![
                        Numeric {
                            pc: 42,
                            op: ScalarOperation::Integer {
                                domain: IntegerType::I32,
                                op: IntegerBinaryOp::Add,
                            },
                            dst: 2,
                            lhs: Slot(2),
                            rhs: Some(Immediate(-1)),
                        },
                        Stage {
                            pc: call_pc - 3,
                            value: 0,
                            src: 1,
                        },
                        Stage {
                            pc: call_pc - 2,
                            value: 1,
                            src: 0,
                        },
                        Stage {
                            pc: call_pc - 1,
                            value: 2,
                            src: 2,
                        },
                        Call(CallSite {
                            pc: call_pc as u32,
                            target: CallTarget::Current(0),
                            args: CallArgs {
                                ref_base: 0,
                                roots: 0,
                                scalars: ScalarSnapshot {
                                    base: 3,
                                    first: 0,
                                    count: 3,
                                },
                            },
                            self_tail: true,
                            result: JitSlot::Scalar(0),
                        }),
                    ],
                    terminator: Return {
                        pc: fallback_pc,
                        value: JitSlot::Scalar(0),
                    },
                },
                JitBlock {
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Return {
                        pc: base_pc,
                        value: JitSlot::Scalar(0),
                    },
                },
            ],
        }],
    );
    let (a, b) = (6.25f64.to_bits(), (-0.0f64).to_bits());
    let args = [a, b, 3];
    let called = instruction(call_pc);

    let first = [(call_pc, [b, a, 2])];
    let (outcome, trace) = invoke_call(entry, &args, CallReply::Tail, None);
    assert_eq!(outcome, (JIT_STATUS_OK, b));
    assert_eq!(trace.calls, first);
    let polls = if EXECUTION_CANCELLATION { 3 } else { 1 };
    assert_eq!(trace.polls.sites, vec![called; polls]);

    // If the runtime declines reuse, resume at the original call's fallthrough.
    let result = 3.5f64.to_bits();
    let (outcome, trace) = invoke_call(entry, &args, CallReply::Scalar(result), None);
    assert_eq!(outcome, (JIT_STATUS_OK, result));
    assert_eq!(trace.calls, first);
    assert_eq!(trace.polls.sites, [called]);

    // The first call owns its poll. A later retry polls the same PC directly.
    for (reply, stop, attempt) in [
        (CallReply::Tail, Some(called), 1),
        (CallReply::CancelAfterTail, None, 2),
    ] {
        let (outcome, trace) = invoke_call(entry, &args, reply, stop);
        assert_eq!(trace.calls, first);
        if EXECUTION_CANCELLATION {
            assert_eq!(outcome, (JIT_STATUS_CANCELLED, UNWRITTEN));
            assert_eq!(trace.polls.sites, vec![called; attempt]);
        } else {
            assert_eq!(outcome, (JIT_STATUS_OK, b));
            assert_eq!(trace.polls.sites, [called]);
        }
    }
}
