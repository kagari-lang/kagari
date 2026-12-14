mod substitute;

use super::{compact_isa, lower};
use crate::{CraneliftBackend, jit::CodeMemory};
use cranelift_codegen::settings::ProbestackStrategy;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::default_libcall_names;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::compact::CompactJitCompiler;
use kagari_exec::{
    abi::{
        native_call::{
            EXECUTION_CANCELLATION, JIT_STATUS_CANCELLED, JIT_STATUS_ENGINE_FAULT, JIT_STATUS_OK,
        },
        representation::ValueType::{Bool, F32, F64, I32, I64, U64},
    },
    heap::{self, ArrayKind},
    jit::{
        DirectCall, InstalledOp, JIT_STATUS_TAIL, JitBanks, JitBlock, JitBody, JitCapacity,
        JitEntryFn,
        JitInstruction::{
            Call, CallWithBanks, Constant, Copy, CopyRoot, Direct, Effect, Hash, Literal, Numeric,
            Primitive, Stage, StageBank,
        },
        JitVmCtx, PollSite,
        ScalarCondition::{LessI32, Truthy},
        ScalarOperand::{Immediate, Slot},
        ScalarPrimitive,
        ScalarTerminator::{Branch, ForLoop, Jump, Return, ReturnRef, Switch, Trap},
        ScalarTrap,
    },
    numeric_exec::payload::operation::{FloatType, ScalarOperation},
    operations::LoopPredicate,
    protocol_exec::hashing::{Part, ScalarHash, single},
};
use kagari_types::{arithmetic::IntegerBinaryOp, scalar::IntegerType};
use std::{array, ffi::c_void, mem, ptr, sync::Mutex};

const UNWRITTEN: u64 = 0xfeed_face_feed_face;

struct PollTrace {
    sites: Vec<usize>,
    stop_at: Option<usize>,
}

impl PollTrace {
    fn record(&mut self, site: usize) -> i32 {
        self.sites.push(site);
        // Bound a loop that keeps polling after a regression in its carried state.
        if (EXECUTION_CANCELLATION && self.stop_at == Some(site)) || self.sites.len() > 16 {
            JIT_STATUS_CANCELLED
        } else {
            JIT_STATUS_OK
        }
    }
}

unsafe extern "C" fn trace_poll(runtime: *mut c_void, site: usize) -> i32 {
    // SAFETY: `invoke` lends this call its exclusive trace state.
    unsafe { &mut *runtime.cast::<PollTrace>() }.record(site)
}

unsafe extern "C" fn unexpected_call(_: *mut c_void, _: usize, _: *const u64, _: *mut u64) -> i32 {
    JIT_STATUS_ENGINE_FAULT
}

unsafe extern "C" fn unexpected_effect(_: *mut c_void, _: usize) -> i32 {
    JIT_STATUS_ENGINE_FAULT
}

unsafe extern "C" fn unexpected_poll(_: *mut c_void, _: usize) -> i32 {
    JIT_STATUS_ENGINE_FAULT
}

fn invoke(entry: JitEntryFn, args: &[u64], stop_at: Option<usize>) -> (i32, u64, Vec<usize>) {
    let mut trace = PollTrace {
        sites: Vec::new(),
        stop_at,
    };
    let context = JitVmCtx::new(
        ptr::from_mut(&mut trace).cast(),
        trace_poll,
        unexpected_call,
        unexpected_effect,
    );
    let (status, out) = invoke_native(entry, args, context);
    (status, out, trace.sites)
}

fn invoke_native(entry: JitEntryFn, args: &[u64], mut context: JitVmCtx) -> (i32, u64) {
    assert_eq!(context.return_pc, usize::MAX);
    let mut out = UNWRITTEN;
    // SAFETY: test bodies have matching arguments, and their code owner and all
    // invocation storage live through the call. Their frames fit the test stack.
    let status = unsafe { entry(&mut context, args.as_ptr(), &mut out) };
    if status == JIT_STATUS_OK {
        assert_ne!(
            context.return_pc,
            usize::MAX,
            "successful entry omitted its return PC"
        );
    } else {
        assert_eq!(
            context.return_pc,
            usize::MAX,
            "failed entry published a return PC"
        );
    }
    (status, out)
}

enum CallReply {
    Scalar(u64),
    Tail,
    CancelAfterTail,
}

struct CallTrace {
    polls: PollTrace,
    calls: Vec<(usize, [u64; 3])>,
    reply: CallReply,
}

impl CallTrace {
    unsafe fn respond(&mut self, pc: usize, out: *mut u64) -> i32 {
        let status = self.polls.record(instruction(pc));
        if status != JIT_STATUS_OK {
            return status;
        }
        match self.reply {
            CallReply::Scalar(bits) => {
                // SAFETY: the call ABI provides a writable result word in the native frame.
                unsafe { out.write(bits) };
                JIT_STATUS_OK
            }
            CallReply::Tail => JIT_STATUS_TAIL,
            CallReply::CancelAfterTail => {
                self.polls.stop_at = Some(instruction(pc));
                JIT_STATUS_TAIL
            }
        }
    }
}

unsafe extern "C" fn trace_call_poll(runtime: *mut c_void, site: usize) -> i32 {
    // SAFETY: each call test lends this poll its exclusive trace state.
    unsafe { &mut *runtime.cast::<CallTrace>() }
        .polls
        .record(site)
}

unsafe extern "C" fn trace_call(
    runtime: *mut c_void,
    pc: usize,
    args: *const u64,
    out: *mut u64,
) -> i32 {
    // SAFETY: `invoke_call` lends this callback its exclusive trace state.
    let trace = unsafe { &mut *runtime.cast::<CallTrace>() };
    // SAFETY: the projected call sites used with this callback stage three words.
    trace
        .calls
        .push((pc, unsafe { args.cast::<[u64; 3]>().read() }));
    // SAFETY: forward the writable result word supplied by the call ABI.
    unsafe { trace.respond(pc, out) }
}

fn invoke_call(
    entry: JitEntryFn,
    args: &[u64],
    reply: CallReply,
    stop_at: Option<usize>,
) -> ((i32, u64), CallTrace) {
    let mut trace = CallTrace {
        polls: PollTrace {
            sites: Vec::new(),
            stop_at,
        },
        calls: Vec::new(),
        reply,
    };
    let mut context = JitVmCtx::new(
        ptr::from_mut(&mut trace).cast(),
        trace_call_poll,
        trace_call,
        unexpected_effect,
    );
    context.capacity = JitCapacity::available(1, 0, [0, 3]);
    (invoke_native(entry, args, context), trace)
}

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

fn instruction(pc: usize) -> usize {
    PollSite::Instruction(pc).encode()
}

fn host_module() -> CodeMemory {
    let backend = CraneliftBackend::for_host().unwrap();
    let isa = compact_isa(&backend.isa).unwrap();
    if cfg!(windows) {
        assert!(isa.flags().enable_probestack());
        assert_eq!(
            isa.flags().probestack_strategy(),
            ProbestackStrategy::Inline
        );
        assert!(!backend.isa.flags().enable_probestack());
    }
    let jit = JITBuilder::with_isa(isa, default_libcall_names());
    CodeMemory(Mutex::new(Some(JITModule::new(jit))))
}

fn compile<const N: usize>(owner: &mut CodeMemory, bodies: [JitBody; N]) -> [JitEntryFn; N] {
    let module = owner.0.get_mut().unwrap().as_mut().unwrap();
    let cancel = CancellationToken::default();
    let ids = bodies.map(|body| lower::define(module, None, &body, &cancel).unwrap().0);
    module.finalize_definitions().unwrap();
    array::from_fn(|i| {
        let code = module.get_finalized_function(ids[i]);
        // SAFETY: `define` emitted the exact host JIT entry ABI into `code`.
        unsafe { mem::transmute::<*const u8, JitEntryFn>(code) }
    })
}

#[test]
fn compact_jit_returns_write_exact_pcs_without_invoking_helpers() {
    let mut owner = host_module();
    let entries = compile(
        &mut owner,
        [
            JitBody {
                overflow: Default::default(),
                slots: vec![],
                param_count: 0,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    instructions: vec![],
                    terminator: Return {
                        pc: 17,
                        value: None,
                    },
                }],
            },
            JitBody {
                overflow: Default::default(),
                slots: vec![I64],
                param_count: 1,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    instructions: vec![],
                    terminator: Return {
                        pc: 29,
                        value: Some(0),
                    },
                }],
            },
            JitBody {
                overflow: Default::default(),
                slots: vec![],
                param_count: 0,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    instructions: vec![],
                    terminator: ReturnRef { pc: 43 },
                }],
            },
        ],
    );
    let args = [(-37i64) as u64];
    for (entry, pc, expected) in [
        (entries[0], 17, UNWRITTEN),
        (entries[1], 29, args[0]),
        (entries[2], 43, UNWRITTEN),
    ] {
        let mut context = JitVmCtx::new(
            ptr::null_mut(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        assert_eq!(context.return_pc, usize::MAX);
        let mut out = UNWRITTEN;
        // SAFETY: the exact generated bodies need no Runtime state or helper;
        // scalar ingress and the result slot are live and disjoint.
        let status = unsafe { entry(&mut context, args.as_ptr(), &mut out) };
        assert_eq!(status, JIT_STATUS_OK);
        assert_eq!(out, expected);
        assert_eq!(context.return_pc, pc);
    }
}

#[test]
fn compact_jit_uses_the_host_abi_and_leaves_output_untouched_on_fault() {
    let mut owner = host_module();
    let [integer, float, hash] = compile(
        &mut owner,
        [
            JitBody {
                overflow: Default::default(),
                slots: vec![I64, I64],
                param_count: 2,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    instructions: vec![Numeric {
                        pc: 9,
                        op: ScalarOperation::Integer {
                            domain: IntegerType::I64,
                            op: IntegerBinaryOp::Add,
                        },
                        dst: 0,
                        lhs: Slot(0),
                        rhs: Some(Slot(1)),
                    }],
                    terminator: Return {
                        pc: 12,
                        value: Some(0),
                    },
                }],
            },
            JitBody {
                overflow: Default::default(),
                slots: vec![F64, F64, F64, F64],
                param_count: 2,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    instructions: vec![
                        Copy { dst: 2, src: 0 },
                        Constant {
                            dst: 3,
                            bits: 0.5f64.to_bits(),
                        },
                        Numeric {
                            pc: 4,
                            op: ScalarOperation::FloatSub(FloatType::F64),
                            dst: 2,
                            lhs: Slot(2),
                            rhs: Some(Slot(1)),
                        },
                        Numeric {
                            pc: 5,
                            op: ScalarOperation::FloatMul(FloatType::F64),
                            dst: 2,
                            lhs: Slot(2),
                            rhs: Some(Slot(3)),
                        },
                        Numeric {
                            pc: 6,
                            op: ScalarOperation::FloatAdd(FloatType::F64),
                            dst: 2,
                            lhs: Slot(2),
                            rhs: Some(Slot(3)),
                        },
                        Numeric {
                            pc: 7,
                            op: ScalarOperation::FloatRem(FloatType::F64),
                            dst: 2,
                            lhs: Slot(2),
                            rhs: Some(Slot(3)),
                        },
                    ],
                    terminator: Return {
                        pc: 8,
                        value: Some(2),
                    },
                }],
            },
            JitBody {
                overflow: Default::default(),
                slots: vec![I32, I64],
                param_count: 1,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    instructions: vec![Hash {
                        dst: 1,
                        src: 0,
                        kind: ScalarHash::I32,
                    }],
                    terminator: Return {
                        pc: 1,
                        value: Some(1),
                    },
                }],
            },
        ],
    );
    let args = [(-20i64) as u64, 2];
    let returned = instruction(12);
    assert_eq!(
        invoke(hash, &args[..1], None),
        (JIT_STATUS_OK, single(Part::I32(-20)), vec![])
    );
    assert_eq!(
        invoke(integer, &args, None),
        (JIT_STATUS_OK, (-18i64) as u64, vec![])
    );
    assert_eq!(
        invoke(integer, &args, Some(returned)),
        (JIT_STATUS_OK, (-18i64) as u64, vec![])
    );
    assert_eq!(
        invoke(integer, &[i64::MAX as u64, 1], Some(returned)),
        (ScalarTrap::Overflow.status(9).unwrap(), UNWRITTEN, vec![])
    );
    assert_eq!(
        invoke(float, &[4.5f64.to_bits(), 8.0f64.to_bits()], None),
        (JIT_STATUS_OK, (-0.25f64).to_bits(), vec![])
    );
    assert_eq!(
        invoke(float, &[5.0f64.to_bits(), 8.0f64.to_bits()], None),
        (JIT_STATUS_OK, (-0.0f64).to_bits(), vec![])
    );
}

#[test]
fn compact_jit_checked_i32_immediates_keep_the_fault_pc_without_polling() {
    let operations = [
        (4, IntegerBinaryOp::Add, 1),
        (7, IntegerBinaryOp::Sub, 2),
        (11, IntegerBinaryOp::Mul, 3),
    ];
    let mut instructions = vec![];
    for (pc, op, immediate) in operations {
        instructions.push(Numeric {
            pc,
            op: ScalarOperation::Integer {
                domain: IntegerType::I32,
                op,
            },
            dst: 0,
            lhs: Slot(0),
            rhs: Some(Immediate(immediate)),
        });
    }
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            overflow: Default::default(),
            slots: vec![I32],
            param_count: 1,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                instructions,
                terminator: Return {
                    pc: 12,
                    value: Some(0),
                },
            }],
        }],
    );
    assert_eq!(
        invoke(entry, &[(-10i32) as u64], None),
        (JIT_STATUS_OK, (-33i32) as u64, vec![])
    );
    for (input, fault) in [(i32::MAX, 4), (i32::MIN, 7), (i32::MAX / 3 + 2, 11)] {
        assert_eq!(
            invoke(entry, &[input as u32 as u64], Some(fault)),
            (
                ScalarTrap::Overflow.status(fault).unwrap(),
                UNWRITTEN,
                vec![]
            )
        );
    }
}

#[test]
fn compact_jit_fused_loop_checks_step_before_taking_and_polling_the_back_edge() {
    let mut owner = host_module();
    let [counted, aliased] = compile(
        &mut owner,
        [
            JitBody {
                overflow: Default::default(),
                slots: vec![I64, I64],
                param_count: 2,
                outgoing_scalars: 0,
                blocks: vec![
                    JitBlock {
                        instructions: vec![],
                        terminator: ForLoop {
                            predicate: LoopPredicate::Less,
                            pc: 4,
                            index: 0,
                            limit: 1,
                            step: 1,
                            back: 0,
                            exit: 1,
                        },
                    },
                    JitBlock {
                        instructions: vec![],
                        terminator: Return {
                            pc: 6,
                            value: Some(0),
                        },
                    },
                ],
            },
            JitBody {
                overflow: Default::default(),
                slots: vec![I32],
                param_count: 1,
                outgoing_scalars: 0,
                blocks: vec![
                    JitBlock {
                        instructions: vec![],
                        terminator: ForLoop {
                            predicate: LoopPredicate::Less,
                            pc: 8,
                            index: 0,
                            limit: 0,
                            step: -1,
                            back: 0,
                            exit: 1,
                        },
                    },
                    JitBlock {
                        instructions: vec![],
                        terminator: Return {
                            pc: 10,
                            value: Some(0),
                        },
                    },
                ],
            },
        ],
    );
    let args = [(-2i64) as u64, 1];
    let back = PollSite::ForLoopBackEdge(4).encode();
    let returned = instruction(6);
    let complete_trace = if EXECUTION_CANCELLATION {
        vec![back, back]
    } else {
        vec![]
    };
    assert_eq!(
        invoke(counted, &args, None),
        (JIT_STATUS_OK, 1, complete_trace.clone())
    );
    assert_eq!(
        invoke(counted, &args, Some(back)),
        if EXECUTION_CANCELLATION {
            (JIT_STATUS_CANCELLED, UNWRITTEN, vec![back])
        } else {
            (JIT_STATUS_OK, 1, vec![])
        }
    );
    assert_eq!(
        invoke(counted, &args, Some(returned)),
        (JIT_STATUS_OK, 1, complete_trace)
    );
    assert_eq!(
        invoke(counted, &[i64::MAX as u64, i64::MIN as u64], Some(back)),
        (ScalarTrap::Overflow.status(4).unwrap(), UNWRITTEN, vec![])
    );
    // With a negative step, reading the old aliased limit would take the back edge.
    let alias_back = PollSite::ForLoopBackEdge(8).encode();
    assert_eq!(
        invoke(aliased, &[0], Some(alias_back)),
        (JIT_STATUS_OK, u64::MAX, vec![])
    );
    assert_eq!(
        invoke(aliased, &[i32::MIN as i64 as u64], Some(alias_back)),
        (ScalarTrap::Overflow.status(8).unwrap(), UNWRITTEN, vec![])
    );
}

#[test]
fn compact_jit_explicit_loop_merges_slot_state_and_polls_only_on_jump_back() {
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            overflow: Default::default(),
            slots: vec![I32, Bool],
            param_count: 2,
            outgoing_scalars: 0,
            blocks: vec![
                JitBlock {
                    instructions: vec![],
                    terminator: Branch {
                        condition: LessI32 {
                            lhs: 0,
                            rhs: Immediate(0),
                        },
                        yes: 1,
                        no: 3,
                    },
                },
                JitBlock {
                    instructions: vec![],
                    terminator: Branch {
                        condition: Truthy(1),
                        yes: 2,
                        no: 4,
                    },
                },
                JitBlock {
                    instructions: vec![Numeric {
                        pc: 30,
                        op: ScalarOperation::Integer {
                            domain: IntegerType::I32,
                            op: IntegerBinaryOp::Add,
                        },
                        dst: 0,
                        lhs: Slot(0),
                        rhs: Some(Immediate(1)),
                    }],
                    terminator: Jump {
                        target: 0,
                        poll: Some(32),
                    },
                },
                JitBlock {
                    instructions: vec![],
                    terminator: Return {
                        pc: 33,
                        value: Some(0),
                    },
                },
                JitBlock {
                    instructions: vec![],
                    terminator: Jump {
                        target: 3,
                        poll: None,
                    },
                },
            ],
        }],
    );
    let negative = (-2i64) as u64;
    let back = instruction(32);

    assert_eq!(
        invoke(entry, &[negative, 1], None),
        (
            JIT_STATUS_OK,
            0,
            if EXECUTION_CANCELLATION {
                vec![back, back]
            } else {
                vec![]
            }
        )
    );
    assert_eq!(
        invoke(entry, &[negative, 1], Some(back)),
        if EXECUTION_CANCELLATION {
            (JIT_STATUS_CANCELLED, UNWRITTEN, vec![back])
        } else {
            (JIT_STATUS_OK, 0, vec![])
        }
    );
    assert_eq!(
        invoke(entry, &[negative, 0], Some(back)),
        (JIT_STATUS_OK, negative, vec![])
    );
}

#[test]
fn compact_jit_switch_distinguishes_sparse_keys_from_dense_low_bits() {
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            overflow: Default::default(),
            slots: vec![U64],
            param_count: 1,
            outgoing_scalars: 0,
            blocks: vec![
                JitBlock {
                    instructions: vec![],
                    terminator: Switch {
                        slot: 0,
                        cases: vec![(0, 1), (1, 2), (u64::MAX, 2)],
                        default: 3,
                    },
                },
                JitBlock {
                    instructions: vec![],
                    terminator: Return {
                        pc: 20,
                        value: Some(0),
                    },
                },
                JitBlock {
                    instructions: vec![],
                    terminator: Return {
                        pc: 21,
                        value: Some(0),
                    },
                },
                JitBlock {
                    instructions: vec![],
                    terminator: Trap { pc: 22 },
                },
            ],
        }],
    );
    for (key, expected_status, expected_out, expected_pc) in [
        (0, JIT_STATUS_OK, 0, 20),
        (1, JIT_STATUS_OK, 1, 21),
        (u64::MAX, JIT_STATUS_OK, u64::MAX, 21),
        (
            1u64 << 32,
            ScalarTrap::Trap.status(22).unwrap(),
            UNWRITTEN,
            usize::MAX,
        ),
    ] {
        let mut trace = PollTrace {
            sites: Vec::new(),
            stop_at: None,
        };
        let mut context = JitVmCtx::new(
            ptr::from_mut(&mut trace).cast(),
            trace_poll,
            unexpected_call,
            unexpected_effect,
        );
        assert_eq!(context.return_pc, usize::MAX);
        let mut out = UNWRITTEN;
        // SAFETY: the generated switch reads one scalar argument; its code,
        // invocation context and disjoint result slot remain live through return.
        let status = unsafe { entry(&mut context, &key, &mut out) };
        assert_eq!((status, out), (expected_status, expected_out));
        assert_eq!(context.return_pc, expected_pc);
        assert!(trace.sites.is_empty(), "switch and return must not poll");
    }
}

#[test]
fn compact_jit_calls_use_the_staged_window_without_a_return_helper() {
    let mut owner = host_module();
    let call_pc = 37;
    let return_pc = 41;
    let [entry] = compile(
        &mut owner,
        [JitBody {
            overflow: Default::default(),
            slots: vec![I32, F64, Bool],
            param_count: 3,
            outgoing_scalars: 4,
            blocks: vec![JitBlock {
                instructions: vec![
                    // A base of zero would read this decoy instead of the first argument.
                    Stage {
                        outgoing: 0,
                        src: 2,
                    },
                    Stage {
                        outgoing: 1,
                        src: 0,
                    },
                    Constant { dst: 0, bits: 19 },
                    Stage {
                        outgoing: 2,
                        src: 1,
                    },
                    Stage {
                        outgoing: 3,
                        src: 2,
                    },
                    Call {
                        pc: call_pc,
                        arg_base: 1,
                        arg_count: 3,
                        result: Some(1),
                        self_tail: false,
                    },
                ],
                terminator: Return {
                    pc: return_pc,
                    value: Some(1),
                },
            }],
        }],
    );
    let args = [(-17i64) as u64, 7.5f64.to_bits(), 1];
    let result = (-0.0f64).to_bits();
    let called = instruction(call_pc);
    let returned = instruction(return_pc);

    let (outcome, trace) = invoke_call(entry, &args, CallReply::Scalar(result), None);
    assert_eq!(outcome, (JIT_STATUS_OK, result));
    assert_eq!(trace.calls, [(call_pc, args)]);
    assert_eq!(trace.polls.sites, [called]);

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
            overflow: Default::default(),
            slots: vec![I32, F32],
            param_count: 2,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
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
                ],
                terminator: ReturnRef { pc: 30 },
            }],
        }],
    );
    let args = [(-17i64) as u64, u64::from((-1.5f32).to_bits())];
    let result = u64::from((-0.0f32).to_bits());
    let expected = [(10, args), (20, [UNWRITTEN, result])];
    let run = |stop_at| {
        let mut old = [0u64; 2];
        let mut new = [UNWRITTEN; 2];
        let mut trace = EffectTrace {
            banks: JitBanks {
                pending: 0,
                sites: ptr::null_mut(),
                roots: ptr::null_mut(),
                scalars: old.as_mut_ptr(),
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
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            overflow: Default::default(),
            slots: vec![F64],
            param_count: 0,
            outgoing_scalars: 1,
            blocks: vec![JitBlock {
                instructions: vec![
                    CopyRoot { src: 0, dst: 1 },
                    Constant { dst: 0, bits: 31 },
                    StageBank { src: 0, dst: 1 },
                    CallWithBanks {
                        pc: 12,
                        scalar_result: Some(0),
                    },
                    CopyRoot { src: 0, dst: 1 },
                    StageBank { src: 0, dst: 1 },
                ],
                terminator: Return {
                    pc: 15,
                    value: Some(0),
                },
            }],
        }],
    );
    let result = (-0.0f64).to_bits();
    let run = |reply, success| {
        // Opaque inline words. Deliberately change both bases at the call.
        let a = ptr::without_provenance_mut(1);
        let b = ptr::without_provenance_mut(5);
        let mut roots = [a, ptr::null_mut()];
        let mut scalars = [0, 0];
        let mut moved = [b, ptr::null_mut()];
        let mut grown = [0, 0];
        let mut trace = BankTrace {
            banks: JitBanks {
                pending: 0,
                sites: ptr::null_mut(),
                roots: roots.as_mut_ptr(),
                scalars: scalars.as_mut_ptr(),
            },
            next: JitBanks {
                pending: 0,
                sites: ptr::null_mut(),
                roots: moved.as_mut_ptr(),
                scalars: grown.as_mut_ptr(),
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
        let context = JitVmCtx::new(
            ptr::from_mut(&mut trace).cast(),
            unexpected_poll,
            trace_banked_call,
            unexpected_effect,
        );
        let outcome = invoke_native(entry, &[], context);
        assert_eq!(roots, [a, a]);
        assert_eq!(scalars, [0, 31]);
        assert_eq!(moved, [b, if success { b } else { ptr::null_mut() }]);
        assert_eq!(grown, [0, if success { result } else { 0 }]);
        (outcome, trace.trace.polls.sites)
    };
    assert_eq!(
        run(CallReply::Scalar(result), true),
        ((JIT_STATUS_OK, result), vec![instruction(12)])
    );
    assert_eq!(
        run(CallReply::Tail, false),
        ((JIT_STATUS_TAIL, UNWRITTEN), vec![instruction(12)])
    );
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
            overflow: Default::default(),
            slots: vec![F64, F64, I32],
            param_count: 3,
            outgoing_scalars: 3,
            blocks: vec![
                JitBlock {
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
                            outgoing: 0,
                            src: 1,
                        },
                        Stage {
                            outgoing: 1,
                            src: 0,
                        },
                        Stage {
                            outgoing: 2,
                            src: 2,
                        },
                        Call {
                            pc: call_pc,
                            arg_base: 0,
                            arg_count: 3,
                            result: Some(0),
                            self_tail: true,
                        },
                    ],
                    terminator: Return {
                        pc: fallback_pc,
                        value: Some(0),
                    },
                },
                JitBlock {
                    instructions: vec![],
                    terminator: Return {
                        pc: base_pc,
                        value: Some(0),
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

#[test]
fn compact_jit_direct_return_cannot_supply_a_faulting_callers_pc() {
    unsafe extern "C" fn unexpected_finish(_: *mut c_void, _: i32, _: usize, _: *mut u64) -> i32 {
        JIT_STATUS_ENGINE_FAULT
    }

    // The child must see the outer constant table even when its immediate
    // caller has no literals. A mismatch must use the original bridge.
    let leaf = JitBody {
        overflow: Default::default(),
        slots: vec![],
        param_count: 0,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            instructions: vec![Literal {
                owner: 42,
                dst: 0,
                index: 0,
            }],
            terminator: Return {
                pc: 19,
                value: None,
            },
        }],
    };
    let site = DirectCall {
        captures: None,
        pc: 3,
        target: 0,
        result: None,
        root_result: None,
        snapshot: None,
        sources: Box::default(),
        terminals: Box::new([(19, None)]),
        bases: [0, 0],
        params: [0, 0],
        ends: [1, 0],
        consumed: [1, 0],
        extents: [1, 0],
        first_out: 0,
        clear: 0,
    };
    let parent = JitBody {
        overflow: Default::default(),
        slots: vec![],
        param_count: 0,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            instructions: vec![Direct(Box::new(site))],
            terminator: Trap { pc: 5 },
        }],
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&[Some(leaf), Some(parent)], &CancellationToken::default())
        .unwrap();
    assert!(image.largest_frame() >= image.entry(0).unwrap().stack_bytes());
    let entry = image.entry(1).unwrap();
    let mut roots = [ptr::null_mut(); 1];
    let mut sites = [u32::MAX];
    let mut banks = JitBanks {
        pending: 0,
        sites: sites.as_mut_ptr(),
        roots: roots.as_mut_ptr(),
        scalars: ptr::null_mut(),
    };
    let table = [1_u64, 0];
    for (owner, available, count, status) in [
        (42, 0, 0, JIT_STATUS_ENGINE_FAULT),
        (41, 1, 0, JIT_STATUS_ENGINE_FAULT),
        (42, 1, 1, ScalarTrap::Trap.status(5).unwrap()),
    ] {
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        ctx.capacity = JitCapacity::available(1, available, [1, 0]);
        ctx.constants = table.as_ptr().cast();
        ctx.constant_owner = owner;
        ctx.finish = Some(unexpected_finish);
        let mut out = UNWRITTEN;
        // SAFETY: the live image and table outlast the call. The child's
        // root and pending PC fit the supplied windows. No arguments or
        // collecting operations are involved and all helpers reject.
        let actual = unsafe { entry.invoke(&mut ctx, [].as_ptr(), &mut out) };
        assert_eq!(actual, status);
        assert_eq!(ctx.return_pc, usize::MAX);
        assert_eq!(out, UNWRITTEN);
        assert_eq!(ctx.direct_entries, count);
        assert_eq!(banks.pending, 0);
        assert_eq!(sites[0], if count == 0 { u32::MAX } else { 3 });
    }
}

#[test]
fn installed_read_uses_no_frame_and_only_retires_roots_after_success() {
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            overflow: Default::default(),
            slots: vec![I32],
            param_count: 0,
            outgoing_scalars: 1,
            blocks: vec![JitBlock {
                instructions: vec![Primitive {
                    pc: 3,
                    kind: InstalledOp::Scalar(ScalarPrimitive::Read(ArrayKind::I16), 0),
                    receiver: 1,
                    scalar_base: 1,
                    first_out: 1,
                    clear: 1,
                }],
                terminator: Return {
                    pc: 5,
                    value: Some(0),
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
        let mut roots = [ptr, ptr];
        let mut scalars = [0, index];
        let mut banks = JitBanks {
            pending: 0,
            sites: ptr::null_mut(),
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
        };
        let mut context = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        context.installed_primitives = installed_primitives;
        assert_eq!(invoke_native(entry, &[], context), expected);
        assert_eq!(roots[0], ptr);
        assert_eq!(roots[1].is_null(), expected.0 == JIT_STATUS_OK);
    }
}
