mod allocation;
mod bindings;
mod calls;
mod columns;
mod origins;
mod stack;

use super::{
    abi, compact_isa, lower,
    origins::Output,
    plan::{Compilation, Plan},
};
use crate::{CraneliftBackend, jit::CodeMemory};
use cranelift_codegen::{ir::InstBuilder, settings::ProbestackStrategy};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Module, default_libcall_names};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{CompactJitCompiler, graph::Poll},
    diagnostic::BackendDiagnosticKind,
};
use kagari_exec::{
    abi::{
        native_call::{
            EXECUTION_CANCELLATION, JIT_STATUS_CANCELLED, JIT_STATUS_ENGINE_FAULT, JIT_STATUS_OK,
        },
        representation::{
            SlotType,
            ValueType::{Bool, F32, F64, I32, I64, U64},
        },
    },
    jit::{
        BlockParams, COUNT_PRIVATE_ENTRIES, CallArgs, CallTarget,
        Home::{Root, Scalar},
        JIT_STATUS_TAIL, JitBanks, JitBlock, JitBody, JitCapacity, JitEntryFn,
        JitInstruction::{Constant, Copy, CopyRoot, Effect, Hash, Numeric, StageRoot, StaticRoot},
        JitLeafBinding, JitSlot, JitTrap, JitVmCtx, Join, JumpKind, NativeSsa, PollSite,
        ScalarCondition::{LessI32, Truthy},
        ScalarOperand::{Immediate, Slot},
        ScalarSnapshot,
        ScalarTerminator::{Branch, ForLoop, Jump, Return, Switch, Trap},
        origins::Part as CodePart,
    },
    numeric_exec::payload::operation::{FloatType, ScalarOperation},
    operations::LoopPredicate,
    protocol_exec::hashing::{Part, ScalarHash, single},
};
use kagari_types::{
    arithmetic::IntegerBinaryOp,
    language::binding,
    scalar::{BuiltinType, IntegerType},
    ty::{NominalTy, Ty},
};
use std::{
    array,
    ffi::c_void,
    mem, ptr,
    sync::{Mutex, atomic::AtomicBool},
};

// Exercise precise callback origins on the requested (slow) arm.
static REQUESTED: AtomicBool = AtomicBool::new(true);

const UNWRITTEN: u64 = 0xfeed_face_feed_face;

fn counted_private(entries: u64) -> u64 {
    if COUNT_PRIVATE_ENTRIES { entries } else { 0 }
}

// Pin the four independent arrays of the native ABI. The tests select
// their own digits independently of the compiler's slot decomposition.
fn sparse_directory(
    page: &[JitLeafBinding; 64],
    digits: [usize; 4],
) -> [Box<[*const c_void; 128]>; 4] {
    let mut levels = array::from_fn(|_| Box::new([ptr::null::<c_void>(); 128]));
    levels[0][..96].fill(page.as_ptr().cast());
    let mut child = page.as_ptr().cast();
    for (level, index) in levels.iter_mut().zip(digits).rev() {
        level[index] = child;
        child = level.as_ptr().cast();
    }
    levels
}

fn scalars(homes: &[u16]) -> NativeSsa {
    NativeSsa {
        homes: homes.iter().copied().map(Scalar).collect(),
        ..NativeSsa::default()
    }
}

// Root-only probes use distinct immediate enum tags as inert bank contents.
fn tag_slots(count: usize) -> Box<[SlotType]> {
    let ty = Ty::enumeration(NominalTy {
        declaration: binding::ordering_declaration(),
        arguments: Vec::new(),
        associated_types: Default::default(),
    });
    vec![SlotType::Value(ty); count].into_boxed_slice()
}

fn loop_inputs(back: u32, parameter: u32, inputs: [u32; 2]) -> (BlockParams, Box<[Join]>) {
    let mut joins = Vec::new();
    let mut parameters = BlockParams::default();
    parameters.push(&mut joins, &[back, BlockParams::ENTRY], parameter, inputs);
    (parameters, joins.into_boxed_slice())
}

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

unsafe extern "C" fn finish(_: *mut c_void, terminal: u64, _: u64) -> i32 {
    (terminal >> 32) as i32
}

unsafe extern "C" fn unexpected_call(_: *mut c_void, _: usize, _: *const u64, _: *mut u64) -> i32 {
    JIT_STATUS_ENGINE_FAULT
}

unsafe extern "C" fn unexpected_remember(_: *mut c_void, _: *mut u8) {
    unreachable!("this fixture has no mutable old objects")
}

unsafe extern "C" fn unexpected_effect(_: *mut c_void, _: usize) -> i32 {
    JIT_STATUS_ENGINE_FAULT
}

unsafe extern "C" fn unexpected_poll(_: *mut c_void, _: usize) -> i32 {
    JIT_STATUS_ENGINE_FAULT
}

fn isolated_context(runtime: *mut c_void) -> JitVmCtx {
    JitVmCtx::new(
        runtime,
        unexpected_poll,
        unexpected_call,
        unexpected_effect,
        unexpected_remember,
    )
}

fn invoke(entry: JitEntryFn, args: &[u64], stop_at: Option<usize>) -> (i32, u64, Vec<usize>) {
    let mut trace = PollTrace {
        sites: Vec::new(),
        stop_at,
    };
    let mut context = JitVmCtx::new(
        ptr::from_mut(&mut trace).cast(),
        trace_poll,
        unexpected_call,
        unexpected_effect,
        unexpected_remember,
    );
    context.cancel_flag = &REQUESTED;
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
    invoke_with_capacity(entry, args, reply, stop_at, JitCapacity::INACTIVE)
}

fn invoke_with_capacity(
    entry: JitEntryFn,
    args: &[u64],
    reply: CallReply,
    stop_at: Option<usize>,
    capacity: JitCapacity,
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
        unexpected_remember,
    );
    context.cancel_flag = &REQUESTED;
    context.capacity = capacity;
    (invoke_native(entry, args, context), trace)
}

fn instruction(pc: usize) -> usize {
    PollSite::Instruction(pc).encode().unwrap()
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
    let mut context = module.make_context();
    let ids = bodies.map(|body| {
        let plan = Plan::new(
            Plan::direct_heap(module),
            Poll::sites(&body).next().is_some(),
            Default::default(),
        );
        lower::define_linked(
            module,
            Output::Standalone,
            &body,
            &cancel,
            &plan,
            &mut context,
            &Compilation::default(),
        )
        .unwrap()
        .id
    });
    module.finalize_definitions().unwrap();
    array::from_fn(|i| {
        let code = module.get_finalized_function(ids[i]);
        // SAFETY: `define` emitted the exact host JIT entry ABI into `code`.
        unsafe { mem::transmute::<*const u8, JitEntryFn>(code) }
    })
}

#[test]
fn definition_rejects_a_missing_native_status_before_emission() {
    let mut owner = host_module();
    let module = owner.0.get_mut().unwrap().as_mut().unwrap();
    let mut context = module.make_context();
    context.func.signature = abi::signature(module);
    let id = module
        .declare_anonymous_function(&context.func.signature)
        .unwrap();
    let mut front = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut context.func, &mut front);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    b.ins().return_(&[]);
    b.seal_all_blocks();
    b.finalize(module.target_config());

    let error = abi::emit(
        module,
        &mut context,
        id,
        &mut Output::Standalone,
        CodePart::Entry,
    )
    .unwrap_err();
    let diagnostic = &error.diagnostics[0];
    assert_eq!(diagnostic.kind, BackendDiagnosticKind::InternalError);
    assert!(
        diagnostic
            .message
            .contains("arguments of return must match function signature"),
        "{diagnostic:?}"
    );
    assert!(context.compiled_code().is_none());
}

#[test]
fn compact_jit_returns_write_exact_pcs_without_invoking_helpers() {
    let mut owner = host_module();
    let entries = compile(
        &mut owner,
        [
            JitBody {
                group_result: None,
                scalar_receiver: false,
                export_leaf: None,
                ssa: NativeSsa::default(),
                overflow: Default::default(),
                slots: vec![],
                param_count: 0,
                ref_count: 0,
                refs: Box::new([]),
                outgoing_refs: 0,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Return {
                        pc: 17,
                        value: JitSlot::Empty,
                    },
                }],
            },
            JitBody {
                group_result: None,
                scalar_receiver: false,
                export_leaf: None,
                ssa: scalars(&[0]),
                overflow: Default::default(),
                slots: vec![I64],
                param_count: 1,
                ref_count: 0,
                refs: Box::new([]),
                outgoing_refs: 0,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Return {
                        pc: 29,
                        value: JitSlot::Scalar(0),
                    },
                }],
            },
            JitBody {
                group_result: None,
                scalar_receiver: false,
                export_leaf: None,
                ssa: NativeSsa {
                    homes: Box::new([Root(0)]),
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
                    instructions: vec![],
                    terminator: Return {
                        pc: 43,
                        value: JitSlot::Root(0),
                    },
                }],
            },
        ],
    );
    let args = [(-37i64) as u64];
    let mut roots = [ptr::without_provenance_mut(1)];
    let mut banks = JitBanks {
        roots: roots.as_mut_ptr(),
        ..JitBanks::default()
    };
    for (entry, pc, expected) in [
        (entries[0], 17, UNWRITTEN),
        (entries[1], 29, args[0]),
        (entries[2], 43, UNWRITTEN),
    ] {
        let mut context = isolated_context(ptr::from_mut(&mut banks).cast());
        assert_eq!(context.return_pc, usize::MAX);
        let mut out = UNWRITTEN;
        // SAFETY: the activated bank covers the reference body. The input
        // and output words are disjoint and all helpers reject.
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
                group_result: None,
                scalar_receiver: false,
                export_leaf: None,
                ssa: scalars(&[0, 1, 0]),
                overflow: Default::default(),
                slots: vec![I64, I64],
                param_count: 2,
                ref_count: 0,
                refs: Box::new([]),
                outgoing_refs: 0,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![Numeric {
                        fits: false,
                        pc: 9,
                        op: ScalarOperation::Integer {
                            domain: IntegerType::I64,
                            op: IntegerBinaryOp::Add,
                        },
                        dst: 2,
                        lhs: Slot(0),
                        rhs: Some(Slot(1)),
                    }],
                    terminator: Return {
                        pc: 12,
                        value: JitSlot::Scalar(2),
                    },
                }],
            },
            JitBody {
                group_result: None,
                scalar_receiver: false,
                export_leaf: None,
                ssa: scalars(&[0, 1, 2, 3, 2, 2, 2, 2]),
                overflow: Default::default(),
                slots: vec![F64, F64, F64, F64],
                param_count: 2,
                ref_count: 0,
                refs: Box::new([]),
                outgoing_refs: 0,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![
                        Copy { dst: 2, src: 0 },
                        Constant {
                            dst: 3,
                            bits: 0.5f64.to_bits(),
                        },
                        Numeric {
                            fits: false,
                            pc: 4,
                            op: ScalarOperation::FloatSub(FloatType::F64),
                            dst: 4,
                            lhs: Slot(2),
                            rhs: Some(Slot(1)),
                        },
                        Numeric {
                            fits: false,
                            pc: 5,
                            op: ScalarOperation::FloatMul(FloatType::F64),
                            dst: 5,
                            lhs: Slot(4),
                            rhs: Some(Slot(3)),
                        },
                        Numeric {
                            fits: false,
                            pc: 6,
                            op: ScalarOperation::FloatAdd(FloatType::F64),
                            dst: 6,
                            lhs: Slot(5),
                            rhs: Some(Slot(3)),
                        },
                        Numeric {
                            fits: false,
                            pc: 7,
                            op: ScalarOperation::FloatRem(FloatType::F64),
                            dst: 7,
                            lhs: Slot(6),
                            rhs: Some(Slot(3)),
                        },
                    ],
                    terminator: Return {
                        pc: 8,
                        value: JitSlot::Scalar(7),
                    },
                }],
            },
            JitBody {
                group_result: None,
                scalar_receiver: false,
                export_leaf: None,
                ssa: scalars(&[0, 1]),
                overflow: Default::default(),
                slots: vec![I32, I64],
                param_count: 1,
                ref_count: 0,
                refs: Box::new([]),
                outgoing_refs: 0,
                outgoing_scalars: 0,
                blocks: vec![JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![Hash {
                        dst: 1,
                        src: 0,
                        kind: ScalarHash::I32,
                    }],
                    terminator: Return {
                        pc: 1,
                        value: JitSlot::Scalar(1),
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
        (JitTrap::Overflow.status(9).unwrap(), UNWRITTEN, vec![])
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
    for (i, (pc, op, immediate)) in operations.into_iter().enumerate() {
        instructions.push(Numeric {
            fits: false,
            pc,
            op: ScalarOperation::Integer {
                domain: IntegerType::I32,
                op,
            },
            dst: i as u32 + 1,
            lhs: Slot(i as u32),
            rhs: Some(Immediate(immediate)),
        });
    }
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: scalars(&[0; 4]),
            overflow: Default::default(),
            slots: vec![I32],
            param_count: 1,
            ref_count: 0,
            refs: Box::new([]),
            outgoing_refs: 0,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions,
                terminator: Return {
                    pc: 12,
                    value: JitSlot::Scalar(3),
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
            (JitTrap::Overflow.status(fault).unwrap(), UNWRITTEN, vec![])
        );
    }
}

#[test]
fn compact_jit_fused_loop_checks_step_before_taking_and_polling_the_back_edge() {
    let mut owner = host_module();
    let (counted_params, counted_joins) = loop_inputs(0, 2, [3, 0]);
    let (aliased_params, aliased_joins) = loop_inputs(0, 1, [2, 0]);
    let callee = JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            local_roots: None,
            joins: counted_joins,
            ..scalars(&[0, 1, 0, 0])
        },
        overflow: Default::default(),
        slots: vec![I64, I64],
        param_count: 2,
        ref_count: 0,
        refs: Box::new([]),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![
            JitBlock {
                parameters: counted_params,
                staged_entry: 0,
                instructions: vec![],
                terminator: ForLoop {
                    predicate: LoopPredicate::Less,
                    pc: 4,
                    index: 2,
                    next: 3,
                    limit: 1,
                    step: 1,
                    back: 0,
                    exit: 1,
                },
            },
            JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![],
                terminator: Return {
                    pc: 6,
                    value: JitSlot::Scalar(3),
                },
            },
        ],
    };
    // Use the real image too. Placement labels must never turn the
    // loop's non-faulting instructions into extra trap origins.
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&[Some(callee.clone())], 1, &CancellationToken::default())
        .unwrap();
    let mut faults = image
        .functions()
        .iter()
        .flat_map(|f| f.faults.iter().map(move |r| f.start + r.start as usize))
        .peekable();
    assert!(faults.peek().is_some());
    for addr in faults {
        let (trap, frames) = image.fault_path(addr).unwrap();
        assert_eq!(trap, JitTrap::Overflow);
        assert!(frames.map(|p| (p.body, p.word)).eq([(0, 4)]));
    }
    bindings::check_inlined_edge(callee.clone());
    let [counted, aliased] = compile(
        &mut owner,
        [
            callee,
            JitBody {
                group_result: None,
                scalar_receiver: false,
                export_leaf: None,
                ssa: NativeSsa {
                    local_roots: None,
                    joins: aliased_joins,
                    ..scalars(&[0; 3])
                },
                overflow: Default::default(),
                slots: vec![I32],
                param_count: 1,
                ref_count: 0,
                refs: Box::new([]),
                outgoing_refs: 0,
                outgoing_scalars: 0,
                blocks: vec![
                    JitBlock {
                        parameters: aliased_params,
                        staged_entry: 0,
                        instructions: vec![],
                        terminator: ForLoop {
                            predicate: LoopPredicate::Less,
                            pc: 8,
                            index: 1,
                            next: 2,
                            limit: 2,
                            step: -1,
                            back: 0,
                            exit: 1,
                        },
                    },
                    JitBlock {
                        parameters: Default::default(),
                        staged_entry: 0,
                        instructions: vec![],
                        terminator: Return {
                            pc: 10,
                            value: JitSlot::Scalar(2),
                        },
                    },
                ],
            },
        ],
    );
    let args = [(-2i64) as u64, 1];
    // Even with polling compiled in, an uncancelled token must not call
    // the cold callback on either taken transfer.
    let quiet = isolated_context(ptr::null_mut());
    assert_eq!(invoke_native(counted, &args, quiet), (JIT_STATUS_OK, 1));
    let back = PollSite::ForLoopBackEdge(4).encode().unwrap();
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
        (JitTrap::Overflow.status(4).unwrap(), UNWRITTEN, vec![])
    );
    // With a negative step, reading the old aliased limit would take the back edge.
    let alias_back = PollSite::ForLoopBackEdge(8).encode().unwrap();
    assert_eq!(
        invoke(aliased, &[0], Some(alias_back)),
        (JIT_STATUS_OK, u64::MAX, vec![])
    );
    assert_eq!(
        invoke(aliased, &[i32::MIN as i64 as u64], Some(alias_back)),
        (JitTrap::Overflow.status(8).unwrap(), UNWRITTEN, vec![])
    );
}

#[test]
fn compact_jit_explicit_loop_merges_slot_state_and_polls_only_on_jump_back() {
    let mut owner = host_module();
    let (parameters, joins) = loop_inputs(2, 2, [3, 0]);
    let [entry] = compile(
        &mut owner,
        [JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa {
                local_roots: None,
                joins,
                ..scalars(&[0, 1, 0, 0])
            },
            overflow: Default::default(),
            slots: vec![I32, Bool],
            param_count: 2,
            ref_count: 0,
            refs: Box::new([]),
            outgoing_refs: 0,
            outgoing_scalars: 0,
            blocks: vec![
                JitBlock {
                    parameters,
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Branch {
                        condition: LessI32 {
                            lhs: 2,
                            rhs: Immediate(0),
                        },
                        yes: 1,
                        no: 3,
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Branch {
                        condition: Truthy(1),
                        yes: 2,
                        no: 4,
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![Numeric {
                        fits: false,
                        pc: 30,
                        op: ScalarOperation::Integer {
                            domain: IntegerType::I32,
                            op: IntegerBinaryOp::Add,
                        },
                        dst: 3,
                        lhs: Slot(2),
                        rhs: Some(Immediate(1)),
                    }],
                    terminator: Jump {
                        target: 0,
                        kind: JumpKind::BackEdge(32),
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Return {
                        pc: 33,
                        value: JitSlot::Scalar(2),
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Jump {
                        target: 3,
                        kind: JumpKind::Forward,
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
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: scalars(&[0]),
            overflow: Default::default(),
            slots: vec![U64],
            param_count: 1,
            ref_count: 0,
            refs: Box::new([]),
            outgoing_refs: 0,
            outgoing_scalars: 0,
            blocks: vec![
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Switch {
                        slot: 0,
                        cases: vec![(0, 1), (1, 2), (u64::MAX, 2)],
                        default: 3,
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Return {
                        pc: 20,
                        value: JitSlot::Scalar(0),
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Return {
                        pc: 21,
                        value: JitSlot::Scalar(0),
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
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
            JitTrap::Trap.status(22).unwrap(),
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
            unexpected_remember,
        );
        context.cancel_flag = &REQUESTED;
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
