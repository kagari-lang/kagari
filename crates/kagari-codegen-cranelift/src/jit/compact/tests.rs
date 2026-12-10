use super::{compact_isa, lower};
use crate::{CraneliftBackend, jit::CodeMemory};
use cranelift_codegen::settings::ProbestackStrategy;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::default_libcall_names;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{
        native_call::{JIT_STATUS_CANCELLED, JIT_STATUS_OK},
        representation::ValueType::{Bool, F64, I32, I64, U64},
    },
    jit::{
        JitEntryFn, JitVmCtx, PollSite, ScalarBlock, ScalarBody,
        ScalarCondition::{LessI32, Truthy},
        ScalarInstruction::{Constant, Copy, Numeric, Poll},
        ScalarOperand::{Immediate, Slot},
        ScalarTerminator::{Branch, ForLoop, Jump, Return, Switch, Trap},
        ScalarTrap,
    },
    numeric_exec::payload::operation::{FloatOperation, FloatType, ScalarOperation},
};
use kagari_types::{integer::IntegerOp, scalar::IntegerType};
use std::{array, ffi::c_void, mem, ptr, sync::Mutex};

const UNWRITTEN: u64 = 0xfeed_face_feed_face;

struct PollTrace {
    sites: Vec<usize>,
    stop_at: Option<usize>,
}

unsafe extern "C" fn trace_poll(runtime: *mut c_void, site: usize) -> i32 {
    // SAFETY: `invoke` lends this call its exclusive trace state.
    let trace = unsafe { &mut *runtime.cast::<PollTrace>() };
    trace.sites.push(site);
    // Bound a loop that keeps polling after a regression in its carried state.
    if trace.stop_at == Some(site) || trace.sites.len() > 16 {
        JIT_STATUS_CANCELLED
    } else {
        JIT_STATUS_OK
    }
}

fn invoke(entry: JitEntryFn, args: &[u64], stop_at: Option<usize>) -> (i32, u64, Vec<usize>) {
    let mut trace = PollTrace {
        sites: Vec::new(),
        stop_at,
    };
    let mut context = JitVmCtx::new(ptr::from_mut(&mut trace).cast(), trace_poll);
    let mut out = UNWRITTEN;
    // SAFETY: test bodies have matching arguments, and their code owner and all
    // invocation storage live through the call. Their frames fit the test stack.
    let status = unsafe { entry(&mut context, args.as_ptr(), &mut out) };
    (status, out, trace.sites)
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

fn compile<const N: usize>(owner: &mut CodeMemory, bodies: [ScalarBody; N]) -> [JitEntryFn; N] {
    let module = owner.0.get_mut().unwrap().as_mut().unwrap();
    let cancel = CancellationToken::default();
    let ids = bodies.map(|body| lower::define(module, &body, &cancel).unwrap().0);
    module.finalize_definitions().unwrap();
    array::from_fn(|i| {
        let code = module.get_finalized_function(ids[i]);
        // SAFETY: `define` emitted the exact host JIT entry ABI into `code`.
        unsafe { mem::transmute::<*const u8, JitEntryFn>(code) }
    })
}

#[test]
fn compact_jit_uses_the_host_abi_and_leaves_output_untouched_on_fault() {
    let mut owner = host_module();
    let [integer, float] = compile(
        &mut owner,
        [
            ScalarBody {
                slots: vec![I64, I64],
                param_count: 2,
                blocks: vec![ScalarBlock {
                    instructions: vec![
                        Poll { pc: 3 },
                        Numeric {
                            pc: 9,
                            op: ScalarOperation::Integer {
                                domain: IntegerType::I64,
                                op: IntegerOp::CheckedAdd,
                            },
                            dst: 0,
                            lhs: Slot(0),
                            rhs: Some(Slot(1)),
                        },
                    ],
                    terminator: Return {
                        pc: 12,
                        value: Some(0),
                    },
                }],
            },
            ScalarBody {
                slots: vec![F64, F64, F64, F64],
                param_count: 2,
                blocks: vec![ScalarBlock {
                    instructions: vec![
                        Copy { dst: 2, src: 0 },
                        Constant {
                            dst: 3,
                            bits: 0.5f64.to_bits(),
                        },
                        Numeric {
                            pc: 4,
                            op: ScalarOperation::Float {
                                domain: FloatType::F64,
                                op: FloatOperation::Sub,
                            },
                            dst: 2,
                            lhs: Slot(2),
                            rhs: Some(Slot(1)),
                        },
                        Numeric {
                            pc: 5,
                            op: ScalarOperation::Float {
                                domain: FloatType::F64,
                                op: FloatOperation::Mul,
                            },
                            dst: 2,
                            lhs: Slot(2),
                            rhs: Some(Slot(3)),
                        },
                        Numeric {
                            pc: 6,
                            op: ScalarOperation::Float {
                                domain: FloatType::F64,
                                op: FloatOperation::Add,
                            },
                            dst: 2,
                            lhs: Slot(2),
                            rhs: Some(Slot(3)),
                        },
                    ],
                    terminator: Return {
                        pc: 7,
                        value: Some(2),
                    },
                }],
            },
        ],
    );
    let args = [(-20i64) as u64, 2];
    let returned = instruction(12);
    assert_eq!(
        invoke(integer, &args, None),
        (
            JIT_STATUS_OK,
            (-18i64) as u64,
            vec![instruction(3), returned]
        )
    );
    assert_eq!(
        invoke(integer, &args, Some(returned)),
        (
            JIT_STATUS_CANCELLED,
            UNWRITTEN,
            vec![instruction(3), returned]
        )
    );
    assert_eq!(
        invoke(integer, &[i64::MAX as u64, 1], Some(returned)),
        (
            ScalarTrap::Overflow.status(9).unwrap(),
            UNWRITTEN,
            vec![instruction(3)]
        )
    );
    assert_eq!(
        invoke(float, &[6.5f64.to_bits(), 8.0f64.to_bits()], None),
        (JIT_STATUS_OK, (-0.25f64).to_bits(), vec![instruction(7)])
    );
}

#[test]
fn compact_jit_fused_loop_checks_step_before_taking_and_polling_the_back_edge() {
    let mut owner = host_module();
    let [counted, aliased] = compile(
        &mut owner,
        [
            ScalarBody {
                slots: vec![I64, I64],
                param_count: 2,
                blocks: vec![
                    ScalarBlock {
                        instructions: vec![Poll { pc: 2 }],
                        terminator: ForLoop {
                            pc: 4,
                            index: 0,
                            limit: 1,
                            step: 1,
                            back: 0,
                            exit: 1,
                        },
                    },
                    ScalarBlock {
                        instructions: vec![],
                        terminator: Return {
                            pc: 6,
                            value: Some(0),
                        },
                    },
                ],
            },
            ScalarBody {
                slots: vec![I32],
                param_count: 1,
                blocks: vec![
                    ScalarBlock {
                        instructions: vec![],
                        terminator: ForLoop {
                            pc: 8,
                            index: 0,
                            limit: 0,
                            step: -1,
                            back: 0,
                            exit: 1,
                        },
                    },
                    ScalarBlock {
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
    let entered = instruction(2);
    let back = PollSite::ForLoopBackEdge(4).encode();
    let returned = instruction(6);
    let complete_trace = vec![entered, back, entered, back, entered, returned];
    assert_eq!(
        invoke(counted, &args, None),
        (JIT_STATUS_OK, 1, complete_trace.clone())
    );
    assert_eq!(
        invoke(counted, &args, Some(back)),
        (JIT_STATUS_CANCELLED, UNWRITTEN, vec![entered, back])
    );
    assert_eq!(
        invoke(counted, &args, Some(returned)),
        (JIT_STATUS_CANCELLED, UNWRITTEN, complete_trace)
    );
    assert_eq!(
        invoke(counted, &[i64::MAX as u64, i64::MIN as u64], Some(back)),
        (
            ScalarTrap::Overflow.status(4).unwrap(),
            UNWRITTEN,
            vec![entered]
        )
    );
    // With a negative step, reading the old aliased limit would take the back edge.
    let alias_back = PollSite::ForLoopBackEdge(8).encode();
    assert_eq!(
        invoke(aliased, &[0], Some(alias_back)),
        (JIT_STATUS_OK, u64::MAX, vec![instruction(10)])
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
        [ScalarBody {
            slots: vec![I32, Bool],
            param_count: 2,
            blocks: vec![
                ScalarBlock {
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
                ScalarBlock {
                    instructions: vec![],
                    terminator: Branch {
                        condition: Truthy(1),
                        yes: 2,
                        no: 4,
                    },
                },
                ScalarBlock {
                    instructions: vec![Numeric {
                        pc: 30,
                        op: ScalarOperation::Integer {
                            domain: IntegerType::I32,
                            op: IntegerOp::CheckedAdd,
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
                ScalarBlock {
                    instructions: vec![],
                    terminator: Return {
                        pc: 33,
                        value: Some(0),
                    },
                },
                ScalarBlock {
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
    let returned = instruction(33);
    assert_eq!(
        invoke(entry, &[negative, 1], None),
        (JIT_STATUS_OK, 0, vec![back, back, returned])
    );
    assert_eq!(
        invoke(entry, &[negative, 1], Some(back)),
        (JIT_STATUS_CANCELLED, UNWRITTEN, vec![back])
    );
    assert_eq!(
        invoke(entry, &[negative, 0], Some(back)),
        (JIT_STATUS_OK, negative, vec![returned])
    );
}

#[test]
fn compact_jit_switch_distinguishes_sparse_keys_from_dense_low_bits() {
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [ScalarBody {
            slots: vec![U64],
            param_count: 1,
            blocks: vec![
                ScalarBlock {
                    instructions: vec![],
                    terminator: Switch {
                        slot: 0,
                        cases: vec![(0, 1), (1, 2), (u64::MAX, 2)],
                        default: 3,
                    },
                },
                ScalarBlock {
                    instructions: vec![],
                    terminator: Return {
                        pc: 20,
                        value: Some(0),
                    },
                },
                ScalarBlock {
                    instructions: vec![],
                    terminator: Return {
                        pc: 21,
                        value: Some(0),
                    },
                },
                ScalarBlock {
                    instructions: vec![],
                    terminator: Trap { pc: 22 },
                },
            ],
        }],
    );
    for (key, pc) in [(0, 20), (1, 21), (u64::MAX, 21)] {
        assert_eq!(
            invoke(entry, &[key], None),
            (JIT_STATUS_OK, key, vec![instruction(pc)])
        );
    }
    assert_eq!(
        invoke(entry, &[1u64 << 32], Some(instruction(22))),
        (ScalarTrap::Trap.status(22).unwrap(), UNWRITTEN, vec![])
    );
}
