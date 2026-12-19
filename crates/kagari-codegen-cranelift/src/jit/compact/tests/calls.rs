//! Snapshot, bank renewal and restart behavior at the callback ABI.
use super::*;
use crate::jit::compact::{abi, lower::Definition, reserve_children};
use cranelift_codegen::{ir::types, isa::CallConv};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Module};
use kagari_codegen::{diagnostic::BackendDiagnosticKind, object::ObjectBody};
use kagari_exec::{
    abi::representation::ValueType::Unit,
    ids::FunctionRef,
    jit::{
        CallSite, Constructor, ConstructorKind, DirectCall,
        JitInstruction::{Call, Construct, Direct, Equal},
        LeafExport,
        ScalarTerminator::Select,
        ScalarWindow, Selection,
        origins::{Part, Transition},
    },
    roots::{LocalRoots, Point, RootFacts, Run, Usage},
};
use std::sync::Arc;

#[test]
fn a_private_caller_cannot_change_the_runtime_callback_abi() {
    let mut owner = host_module();
    let module = owner.0.get_mut().unwrap().as_ref().unwrap();
    let mut context = module.make_context();
    context.func.signature.call_conv = CallConv::Fast;
    let mut frontend = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut context.func, &mut frontend);
    let pointer = module.target_config().pointer_type();
    let sig = abi::import_callback(module, &mut builder, [pointer; 4], types::I32);
    let platform = CallConv::triple_default(module.isa().triple());
    assert_ne!(platform, CallConv::Fast);
    assert_eq!(builder.func.dfg.signatures[sig].call_conv, platform);
}

#[test]
fn terminal_calls_share_the_largest_private_stack_reservation() {
    let code = |id, stack_bytes, core_stack| Definition {
        id: FuncId::from_u32(id),
        bounds: ObjectBody {
            stack_bytes,
            code_bytes: 64,
        },
        core_stack,
    };
    // Forward and backward calls. The first child's public adapter is
    // expensive, but only the second child's core reaches a second page.
    let mut entries = [
        Some((code(0, 16_384, Some(32)), None)),
        Some((code(1, 192, Some(128)), Some(code(2, 96, None)))),
        Some((code(3, 8_320, Some(8_208)), None)),
        Some((code(4, 96, Some(48)), None)),
    ];
    let cancel = CancellationToken::default();
    reserve_children(&mut entries, [(1, vec![0, 2, 0]), (3, vec![1])], &cancel).unwrap();
    let (current, general) = entries[1].unwrap();
    assert_eq!(current.bounds.stack_bytes, 8_400);
    assert_eq!(general.unwrap().bounds.stack_bytes, 96);
    assert_eq!(current.core_stack, Some(8_336));
    let (ancestor, _) = entries[3].unwrap();
    assert_eq!(ancestor.bounds.stack_bytes, 8_432);
    assert_eq!(ancestor.core_stack, Some(8_384));
    entries[1] = Some((code(1, u32::MAX - 31, None), None));
    let error = reserve_children(&mut entries, vec![(1, vec![0])], &cancel).unwrap_err();
    assert_eq!(error.diagnostics.len(), 1);
    assert_eq!(
        error.diagnostics[0].kind,
        BackendDiagnosticKind::InternalError
    );
    assert_eq!(
        error.diagnostics[0].message,
        "reserved private stack bound overflow"
    );
}

#[test]
fn wide_mixed_arguments_cross_the_adapter_and_private_call_without_scalar_staging() {
    // Exercise every nonzero radix displacement and an in-page offset.
    const SLOT: usize = (31 << 27) | (13 << 20) | (7 << 13) | (22 << 6) | 1;
    // More than 4 KiB on the stack even with eight integer argument registers.
    // The final float follows sub-word arguments and exceeds the FP registers.
    const FIRST_FLOAT: usize = 528;
    let mut slots = vec![I64; FIRST_FLOAT];
    // A scalar receiver precedes the roots on the private machine edge.
    slots[0] = I32;
    slots.extend([F64; 10]);
    slots.extend([Unit, Bool, I32, F64]);
    let count = slots.len() as u16;
    let last = u32::from(count - 1);
    let first_root = u32::from(count);
    let block = |terminator| JitBlock {
        parameters: Default::default(),
        staged_entry: 0,
        instructions: Vec::new(),
        terminator,
    };
    let body = |blocks| JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: (0..count).map(Scalar).chain([Root(0), Root(1)]).collect(),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: slots.clone(),
        param_count: slots.len(),
        ref_count: 2,
        refs: tag_slots(2),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks,
    };
    let mut leaf = body(vec![
        block(Branch {
            condition: Truthy(last - 2),
            yes: 1,
            no: 3,
        }),
        block(Branch {
            condition: LessI32 {
                lhs: last - 1,
                rhs: Immediate(0),
            },
            yes: 2,
            no: 3,
        }),
        block(Branch {
            condition: Truthy(first_root + 2),
            yes: 5,
            no: 3,
        }),
        block(Trap { pc: 9 }),
        block(Return {
            pc: 7,
            value: JitSlot::Scalar(last),
        }),
        block(Branch {
            condition: LessI32 {
                lhs: 0,
                rhs: Immediate(-17),
            },
            yes: 4,
            no: 3,
        }),
    ]);
    let mut homes = leaf.ssa.homes.to_vec();
    homes.push(Scalar(count - 3));
    leaf.ssa.homes = homes.into();
    leaf.blocks[2].instructions.push(Equal {
        pc: 6,
        dst: first_root + 2,
        left: first_root,
        right: first_root + 1,
        text: false,
        invert: true,
    });
    leaf.export_leaf = Some(LeafExport::Slot(0));
    leaf.scalar_receiver = true;
    // The caller exchanges the first and last floating-point arguments.
    let result = JitSlot::Scalar(first_root + 3);
    let mut caller = body(vec![block(Return {
        pc: 2051,
        value: result,
    })]);
    caller.outgoing_scalars = slots.len();
    caller.ssa.operands = (0..first_root + 2).collect();
    caller.ssa.operands.swap(FIRST_FLOAT, last as usize);
    caller.outgoing_refs = 2;
    caller.ssa.homes = (0..count)
        .map(Scalar)
        .chain([Root(0), Root(1), Root(0), Scalar(count - 1)])
        .collect();
    // Materialize the first root before its local is replaced. Loading
    // both actuals from locals at the call would pass two equal tags.
    caller.blocks[0].instructions.extend([
        StageRoot {
            dst: 2,
            src: first_root,
        },
        CopyRoot {
            dst: first_root + 2,
            src: first_root + 1,
        },
        StageRoot {
            dst: 3,
            src: first_root + 1,
        },
    ]);
    caller.blocks[0]
        .instructions
        .push(Direct(Box::new(DirectCall {
            scalar_receiver: true,
            slot: Some(FunctionRef::new(SLOT)),
            captures: None,
            pc: 2048,
            target: 0,
            result,
            args: CallArgs {
                deferred: false,
                scalars: ScalarSnapshot {
                    first: 0,
                    base: count,
                    count,
                },
                ref_base: 2,
                roots: 2,
            },
        })));
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&[Some(leaf), Some(caller)], &CancellationToken::default())
        .unwrap();

    let nan = 0x7ff8_0000_0000_1234;
    let negative_zero = (-0.0_f64).to_bits();
    let mut input = vec![0; slots.len()];
    input[0] = (-18_i64) as u64;
    input[FIRST_FLOAT] = nan;
    input[last as usize - 2..].copy_from_slice(&[1, (-17_i64) as u64, negative_zero]);
    for (index, pc, expected, children) in [(1, 2051, nan, 1), (0, 7, negative_zero, 0)] {
        let entry = image.entry(index).unwrap();
        let mut sites = [u32::MAX];
        let mut storage = input.clone();
        storage.resize(2 * slots.len(), UNWRITTEN);
        let first = ptr::without_provenance_mut(5);
        let second = ptr::without_provenance_mut(9);
        let mut roots = [first, second, ptr::null_mut(), ptr::null_mut()];
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            sites: sites.as_mut_ptr(),
            scalars: storage.as_mut_ptr(),
            staged: storage.as_mut_ptr().wrapping_add(slots.len()),
            ..JitBanks::default()
        };
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            unexpected_call,
            unexpected_effect,
        );
        ctx.capacity = JitCapacity::available(0, 0, [0, 0]);
        ctx.finish = Some(finish);
        let mut out = UNWRITTEN;
        // SAFETY: both entries share this readable prefix. The leaf has
        // machine space only. The caller has its own two-slot root window.
        let status = unsafe {
            entry
                .select(true)
                .invoke(&mut ctx, storage.as_ptr(), &mut out)
        };
        assert_eq!((status, ctx.return_pc, out), (JIT_STATUS_OK, pc, expected));
        assert_eq!(ctx.direct_entries, counted_private(children));
        assert_eq!(roots[0], if index == 1 { second } else { first });
        assert_eq!(&roots[2..], &[ptr::null_mut(); 2]);
        assert_eq!(&storage[..slots.len()], &input);
        assert!(storage[slots.len()..].iter().all(|&word| word == UNWRITTEN));
        assert!(entry.select(true).stack_bytes() >= (FIRST_FLOAT - 8) * size_of::<u64>());

        // The retained signature comes from evaluated arguments. Exercise
        // the same mixed register and stack boundary through a stable slot.
        if index == 1 {
            let (function, _) = image.entry(0).unwrap().leaf().unwrap();
            let mut bindings = [JitLeafBinding::default(); 64];
            bindings[1] = JitLeafBinding {
                signature: 0,
                function: Some(function),
                body: 0,
            };
            let directory = sparse_directory(&bindings, [127, 13, 7, 22]);
            ctx.capacity = JitCapacity::RETAINED;
            ctx.bindings = directory[0].as_ptr();
            ctx.direct_entries = 0;
            ctx.return_pc = 0;
            out = UNWRITTEN;
            roots[0] = first;
            // SAFETY: the stable slot names the pinned core. The tables
            // cover the full prefix and there are no interface applications.
            let status = unsafe {
                entry
                    .select(false)
                    .invoke(&mut ctx, storage.as_ptr(), &mut out)
            };
            assert_eq!((status, ctx.return_pc, out), (JIT_STATUS_OK, pc, nan));
            assert_eq!(ctx.direct_entries, counted_private(1));
            assert_eq!(roots, [second, second, ptr::null_mut(), ptr::null_mut()]);
            assert!(storage[slots.len()..].iter().all(|&word| word == UNWRITTEN));
            assert!(entry.select(false).stack_bytes() >= (FIRST_FLOAT - 8) * size_of::<u64>());

            // Exhausted machine credit and a missing slot must each replay
            // the original staged arguments, without entering the leaf.
            for (capacity, binding) in [
                (JitCapacity::available(1, 0, [1, 1]), bindings[1]),
                (JitCapacity::RETAINED, JitLeafBinding::default()),
            ] {
                bindings[1] = binding;
                let directory = sparse_directory(&bindings, [127, 13, 7, 22]);
                ctx.capacity = capacity;
                ctx.bindings = directory[0].as_ptr();
                ctx.direct_entries = 0;
                roots[0] = first;
                roots[2..].fill(ptr::null_mut());
                storage[slots.len()..].fill(UNWRITTEN);
                out = UNWRITTEN;
                // SAFETY: the same banks also cover the full Runtime
                // window. The callback reports failure without a result.
                let status = unsafe {
                    entry
                        .select(false)
                        .invoke(&mut ctx, storage.as_ptr(), &mut out)
                };
                assert_eq!(
                    (status, ctx.direct_entries, out),
                    (JIT_STATUS_ENGINE_FAULT, 0, UNWRITTEN)
                );
                assert_eq!(&roots[2..], &[first, second]);
                assert_eq!(storage[slots.len() + FIRST_FLOAT], negative_zero);
                assert_eq!(storage[slots.len() + last as usize], nan);
            }
        }
    }
}

unsafe extern "C" fn finish(_: *mut c_void, terminal: u64, _: u64) -> i32 {
    (terminal >> 32) as i32
}

#[repr(C)]
struct EffectTrace {
    banks: JitBanks,
    next: *mut u64,
    visits: Vec<(usize, [u64; 2])>,
    publications: Vec<(usize, [ScalarWindow; 2])>,
    stop_at: Option<usize>,
    reply: u64,
}

unsafe extern "C" fn trace_effect(runtime: *mut c_void, pc: usize) -> i32 {
    // SAFETY: this test lends one trace and initialized two-word windows
    // for the published frame and any pending child through return.
    let trace = unsafe { &mut *runtime.cast::<EffectTrace>() };
    let pending = mem::take(&mut trace.banks.pending);
    let ranges = mem::take(&mut trace.banks.inputs);
    trace.publications.push((pending, ranges));
    let bank = if pending == 0 {
        trace.banks.scalars
    } else {
        trace.banks.staged
    };
    let values = unsafe { bank.cast::<[u64; 2]>().read() };
    trace.visits.push((pc, values));
    if trace.stop_at == Some(pc) {
        return JIT_STATUS_CANCELLED;
    }
    if pc == 10 {
        trace.banks.scalars = trace.next;
        trace.banks.staged = trace.next.wrapping_add(2);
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
    let mut joins = Vec::new();
    // Block 5 consumes the last three words of [i, j, f, b].
    let mut single = BlockParams::default();
    single.push(&mut joins, &[1, 2, 4], 7, [0, 3, 0]);
    // Block 6 needs both integers, staged in opposite orders.
    let mut pair = BlockParams::default();
    pair.push(&mut joins, &[2, 3], 8, [0, 3]);
    pair.push(&mut joins, &[2, 3], 9, [3, 0]);
    let consume = |parameters, pc: usize, target, first, base, dst: u32| JitBlock {
        parameters,
        staged_entry: 0,
        instructions: vec![
            // Neither integer can be reconstructed from the current locals.
            Constant { dst, bits: 19 },
            Constant {
                dst: dst + 1,
                bits: 20,
            },
            Call(CallSite {
                pc: pc as u32,
                target: CallTarget::Native(target),
                args: CallArgs {
                    deferred: false,
                    ref_base: 0,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        base,
                        first,
                        count: 3,
                    },
                },
                self_tail: false,
                result: JitSlot::Scalar(dst + 2),
            }),
        ],
        terminator: Return {
            pc: pc + 4,
            value: JitSlot::Scalar(dst + 2),
        },
    };
    let [entry] = compile(
        &mut owner,
        [JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa {
                origin: None,
                working: Default::default(),
                applications: Default::default(),
                local_roots: None,
                homes: Box::new([0, 1, 2, 3, 0, 0, 0, 0, 0, 3, 0, 3, 1, 0, 3, 1].map(Scalar)),
                joins: joins.into_boxed_slice(),
                operands: Box::new([7, 1, 2, 8, 9, 1]),
            },
            overflow: Default::default(),
            slots: vec![I32, F64, Bool, I32],
            param_count: 3,
            ref_count: 0,
            refs: Box::new([]),
            outgoing_refs: 0,
            outgoing_scalars: 4,
            blocks: vec![
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![Constant { dst: 3, bits: 23 }],
                    terminator: Branch {
                        condition: Truthy(2),
                        yes: 1,
                        no: 2,
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    // A hit overwrites the selector after staging it.
                    terminator: Select(Box::new(Selection {
                        slot: 0,
                        low: -17,
                        dst: [4, 5],
                        target: 5,
                        default: 3,
                        site: (0, 15),
                        values: Box::new([11, 12, 13, 13]),
                    })),
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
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
                    parameters: Default::default(),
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
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![Constant { dst: 6, bits: 13 }],
                    terminator: Jump {
                        target: 5,
                        kind: JumpKind::Forward,
                    },
                },
                consume(single, call_pc, 0, 0, 5, 10),
                consume(pair, pair_pc, 1, 3, 4, 13),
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
    let child = || JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([
                Scalar(0),
                Scalar(1),
                Scalar(1),
                Scalar(0),
                Scalar(1),
                Root(0),
            ]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![I32, F32],
        param_count: 2,
        ref_count: 0,
        refs: tag_slots(1),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![
                // Increasing definition IDs name descending physical homes.
                Copy { src: 1, dst: 2 },
                Copy { src: 0, dst: 3 },
                Effect {
                    pc: 10,
                    inputs: [JitSlot::Scalar(2), JitSlot::Scalar(3), JitSlot::Empty],
                    output: JitSlot::Scalar(4),
                },
                Effect {
                    pc: 20,
                    inputs: [JitSlot::Empty, JitSlot::Scalar(4), JitSlot::Empty],
                    output: JitSlot::Empty,
                },
                // Without relocation there is no static bank to dereference.
                StaticRoot {
                    pc: 21,
                    slot: None,
                    dst: 5,
                },
            ],
            terminator: Return {
                pc: 30,
                value: JitSlot::Root(5),
            },
        }],
    };
    let [entry] = compile(&mut owner, [child()]);
    let args = [(-17i64) as u64, u64::from((-1.5f32).to_bits())];
    let result = u64::from((-0.0f32).to_bits());
    let expected = [
        (10, args),
        (20, [UNWRITTEN, result]),
        (21, [UNWRITTEN, result]),
    ];
    let run = |stop_at| {
        // Pad through the largest definition ID so a wrong offset is
        // observed as a sentinel change, not an out-of-bounds access.
        let mut old = [UNWRITTEN; 5];
        let mut roots = [ptr::without_provenance_mut(1)];
        let mut new = [UNWRITTEN; 5];
        let mut trace = EffectTrace {
            banks: JitBanks {
                sites: ptr::null_mut(),
                roots: roots.as_mut_ptr(),
                scalars: old.as_mut_ptr(),
                ..JitBanks::default()
            },
            next: new.as_mut_ptr(),
            visits: Vec::new(),
            publications: Vec::new(),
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
        assert_eq!(old[..2], args);
        assert_eq!(old[2..], [UNWRITTEN; 3]);
        assert_eq!(new[2..], [UNWRITTEN; 3]);
        assert!(
            trace
                .publications
                .iter()
                .all(|&entry| entry == (0, [ScalarWindow::default(); 2]))
        );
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

    // A machine caller leaves one child pending until its first effect.
    // Cancel after relocation so the child cannot complete or be replayed.
    pending_effects(child(), args, result, &expected[..2]);
}

fn pending_effects(child: JitBody, args: [u64; 2], result: u64, expected: &[(usize, [u64; 2])]) {
    let caller = JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([Scalar(0), Scalar(1), Root(0)]),
            operands: Box::new([0, 1]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![I32, F32],
        param_count: 2,
        ref_count: 0,
        refs: tag_slots(1),
        outgoing_refs: 0,
        outgoing_scalars: 2,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![Direct(Box::new(DirectCall {
                scalar_receiver: false,
                slot: None,
                captures: None,
                pc: 4,
                target: 0,
                result: JitSlot::Root(2),
                args: CallArgs {
                    deferred: false,
                    ref_base: 1,
                    roots: 0,
                    scalars: ScalarSnapshot {
                        first: 0,
                        base: 2,
                        count: 2,
                    },
                },
            }))],
            terminator: Return {
                pc: 6,
                value: JitSlot::Root(2),
            },
        }],
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&[Some(child), Some(caller)], &CancellationToken::default())
        .unwrap();
    // The private call, its publication exit and the original miss have
    // the same script word but three distinct native continuations.
    let mut mapped = Vec::new();
    for f in image.functions() {
        for site in &f.returns {
            let address = f.start + site.offset as usize;
            let (owner, origin) = image.return_site(address).unwrap();
            assert!(ptr::eq(owner, f));
            assert!(ptr::eq(image.instruction_owner(address - 1).unwrap(), f));
            assert!(image.return_site(address - 1).is_none());
            mapped.push((owner.body, owner.part, origin));
        }
    }
    assert_eq!(
        image
            .functions()
            .iter()
            .map(|f| f.bytes as usize)
            .sum::<usize>(),
        image.code_bytes()
    );
    assert!(mapped.contains(&(0, Part::Adapter, Transition::Adapter)));
    for pc in [10, 20, 21] {
        assert!(mapped.contains(&(0, Part::Core, Transition::Effect(pc))));
    }
    for site in [
        Transition::Private(4),
        Transition::Finish(4),
        Transition::Call(4),
    ] {
        assert!(mapped.contains(&(1, Part::Entry, site)));
    }

    let mut sites = [u32::MAX];
    let mut roots = [ptr::null_mut(); 2];
    let mut old = [UNWRITTEN; 7];
    let mut new = [UNWRITTEN; 5];
    let mut trace = EffectTrace {
        banks: JitBanks {
            sites: sites.as_mut_ptr(),
            roots: roots.as_mut_ptr(),
            scalars: old.as_mut_ptr(),
            staged: old.as_mut_ptr().wrapping_add(2),
            ..JitBanks::default()
        },
        next: new.as_mut_ptr(),
        visits: Vec::new(),
        publications: Vec::new(),
        stop_at: Some(20),
        reply: result,
    };
    let mut ctx = JitVmCtx::new(
        ptr::from_mut(&mut trace).cast(),
        unexpected_poll,
        unexpected_call,
        trace_effect,
    );
    ctx.capacity = JitCapacity::available(1, 1, [1, 2]);
    ctx.finish = Some(finish);
    // Ordinary code must leave even an existing counter untouched.
    ctx.direct_entries = UNWRITTEN;
    let mut out = UNWRITTEN;
    let entry = image.entry(1).unwrap();
    // SAFETY: the caller lends one PC, one root and two scalar words to
    // its only child. Both scalar windows stay live across relocation.
    let status = unsafe { entry.select(true).invoke(&mut ctx, args.as_ptr(), &mut out) };
    assert_eq!((status, out), (JIT_STATUS_CANCELLED, UNWRITTEN));
    assert_eq!(sites, [4]);
    assert_eq!(ctx.direct_entries, UNWRITTEN + counted_private(1));
    assert_eq!(trace.visits, expected);
    let word = |base| ScalarWindow { base, count: 1 };
    assert_eq!(
        trace.publications,
        [
            (1, [word(0), word(1)]),
            (0, [word(1), ScalarWindow::default()]),
        ]
    );
    assert_eq!(old[..2], [UNWRITTEN; 2]);
    assert_eq!(old[2..4], args);
    assert_eq!(old[4..], [UNWRITTEN; 3]);
    assert_eq!(new[2..], [UNWRITTEN; 3]);
    assert_eq!(trace.banks.pending, 0);
    assert_eq!(trace.banks.inputs, [ScalarWindow::default(); 2]);
}

#[test]
fn compact_jit_banked_calls_signal_runtime_staging_and_do_not_restart() {
    unsafe extern "C" fn back(_: *mut c_void, site: usize) -> i32 {
        if site == PollSite::ForLoopBackEdge(10).encode().unwrap() {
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

    let body = |mut call: Vec<_>| {
        let (parameters, joins) = loop_inputs(0, 3, [6, 0]);
        let mut refs = tag_slots(4);
        let tag = refs[0].semantic_type().clone();
        refs[3] = SlotType::Value(Ty::tuple(vec![
            tag.clone(),
            tag,
            Ty::builtin(BuiltinType::F64),
        ]));
        JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa {
                origin: None,
                working: Default::default(),
                applications: Default::default(),
                local_roots: None,
                homes: Box::new([
                    Scalar(0),
                    Scalar(1),
                    Root(0),
                    Scalar(0),
                    Root(1),
                    Root(2),
                    Scalar(0),
                    Scalar(2),
                    Scalar(2),
                    Root(1),
                    Root(2),
                    Root(3),
                ]),
                // The second root is staged before its home is overwritten
                // by definition 10. Both sites must keep definition 5.
                operands: Box::new([7, 2, 5, 8, 2, 5]),
                joins,
            },
            overflow: Default::default(),
            slots: vec![I32, I32, F64],
            param_count: 2,
            ref_count: 1,
            refs,
            outgoing_refs: 2,
            outgoing_scalars: 1,
            blocks: vec![
                JitBlock {
                    parameters,
                    staged_entry: 0,
                    instructions: vec![
                        StaticRoot {
                            pc: 9,
                            slot: Some(1),
                            dst: 4,
                        },
                        CopyRoot { src: 4, dst: 5 },
                    ],
                    terminator: ForLoop {
                        predicate: LoopPredicate::Less,
                        pc: 10,
                        index: 3,
                        next: 6,
                        limit: 1,
                        step: 1,
                        back: 0,
                        exit: 1,
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: {
                        call.extend([
                            StaticRoot {
                                pc: 13,
                                slot: Some(1),
                                dst: 9,
                            },
                            // Snapshot the renewed loop destination before replacing it.
                            StageRoot { src: 5, dst: 5 },
                            CopyRoot { src: 9, dst: 10 },
                            StageRoot { src: 2, dst: 4 },
                            // Only an actual consumer exposes this word to Runtime.
                            Construct(Constructor {
                                pc: 14,
                                dst: 11,
                                kind: ConstructorKind::Tuple,
                                args: CallArgs {
                                    deferred: false,
                                    ref_base: 4,
                                    roots: 2,
                                    scalars: ScalarSnapshot {
                                        first: 3,
                                        base: 3,
                                        count: 1,
                                    },
                                },
                                requires_host_check: false,
                            }),
                        ]);
                        call
                    },
                    terminator: Return {
                        pc: 15,
                        value: JitSlot::Scalar(8),
                    },
                },
            ],
        }
    };
    let args = CallArgs {
        deferred: false,
        ref_base: 4,
        roots: 2,
        scalars: ScalarSnapshot {
            base: 3,
            first: 0,
            count: 1,
        },
    };
    let native = body(vec![
        StageRoot { src: 2, dst: 4 },
        StageRoot { src: 5, dst: 5 },
        Constant { dst: 7, bits: 31 },
        Call(CallSite {
            pc: 12,
            target: CallTarget::Native(0),
            args,
            self_tail: false,
            result: JitSlot::Scalar(8),
        }),
    ]);
    // The sparse batch has no private entry for the exact target. Replay
    // both banks, including the deferred copy from the loop, at PC 12.
    let mut missing = body(vec![
        Constant { dst: 7, bits: 31 },
        Direct(Box::new(DirectCall {
            scalar_receiver: false,
            slot: None,
            pc: 12,
            target: 2,
            captures: None,
            args: CallArgs {
                deferred: true,
                ..args
            },
            result: JitSlot::Scalar(8),
        })),
    ]);
    // The trace also observes the three locals at each transfer.
    // Unlike the unmapped Native call, keep the loop copy in SSA here.
    // Its renewed value c must reach slot 5 before the overwrite by a.
    missing.ssa.local_roots = Some(RootFacts {
        map: Arc::new(LocalRoots {
            locals: 4,
            lanes: Box::new([Box::new([
                Run {
                    through: Point::before(9),
                    live: 1,
                },
                Run {
                    through: Point::after(9),
                    live: 3,
                },
                Run {
                    through: Point::before(12),
                    live: 7,
                },
                Run {
                    through: Point::before(13),
                    live: 5,
                },
                Run {
                    through: Point::before(14),
                    live: 7,
                },
            ])]),
        }),
        usage: Box::new([
            Usage {
                reads: 2,
                writes: 0,
            },
            Usage {
                reads: 4,
                writes: 2,
            },
            Usage {
                reads: 4,
                writes: 2,
            },
            Usage {
                writes: 1,
                ..Usage::default()
            },
        ]),
    });
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(native), Some(missing), None],
            &CancellationToken::default(),
        )
        .unwrap();

    for body in [0, 1] {
        let entry = image.functions().iter().find(|f| f.body == body).unwrap();
        assert!(
            entry
                .returns
                .iter()
                .any(|s| s.transition == Transition::Call(12))
        );
        assert_eq!(
            entry
                .returns
                .iter()
                .any(|s| s.transition == Transition::ForLoopBackEdge(10)),
            EXECUTION_CANCELLATION
        );
    }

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
        let mut roots = [a, none, none, none, none, none];
        let mut scalars = [0; 4];
        let c = ptr::without_provenance_mut(9);
        let mut moved = [b, none, c, none, none, none];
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
        context.cancel_flag = &REQUESTED;
        let mut out = UNWRITTEN;
        // SAFETY: the linked image, both complete bank sets and trace
        // outlive the invocation. Inline roots are only copied.
        let status = unsafe {
            entry
                .select(false)
                .invoke(&mut context, [0, 2].as_ptr(), &mut out)
        };
        assert_eq!(context.return_pc, if success { 15 } else { usize::MAX });
        assert_eq!(roots, [a, b, b, none, a, b]);
        assert_eq!(scalars, [0, 0, 0, 31]);
        assert_eq!(
            moved,
            if success {
                [b, a, a, none, b, c]
            } else {
                [b, none, c, none, none, none]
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
    let back_pc = 53;
    let base_pc = 54;
    // Both the prologue and each restart must feed the new
    // counter into the same parameter as the ordinary back edge.
    let (parameters, joins) = loop_inputs(3, 3, [6, 2]);
    let [entry] = compile(
        &mut owner,
        [JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa {
                origin: None,
                working: Default::default(),
                applications: Default::default(),
                local_roots: None,
                homes: Box::new([0, 1, 2, 2, 2, 0, 2].map(Scalar)),
                joins,
                operands: Box::new([1, 0, 4]),
            },
            overflow: Default::default(),
            slots: vec![F64, F64, I32],
            param_count: 3,
            ref_count: 0,
            refs: Box::new([]),
            outgoing_refs: 0,
            outgoing_scalars: 3,
            blocks: vec![
                JitBlock {
                    parameters,
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Branch {
                        condition: LessI32 {
                            lhs: 3,
                            rhs: Immediate(1),
                        },
                        yes: 2,
                        no: 1,
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![
                        Numeric {
                            fits: false,
                            pc: 42,
                            op: ScalarOperation::Integer {
                                domain: IntegerType::I32,
                                op: IntegerBinaryOp::Add,
                            },
                            dst: 4,
                            lhs: Slot(3),
                            rhs: Some(Immediate(-1)),
                        },
                        Call(CallSite {
                            pc: call_pc as u32,
                            target: CallTarget::Current(0),
                            args: CallArgs {
                                deferred: false,
                                ref_base: 0,
                                roots: 0,
                                scalars: ScalarSnapshot {
                                    base: 3,
                                    first: 0,
                                    count: 3,
                                },
                            },
                            self_tail: true,
                            result: JitSlot::Scalar(5),
                        }),
                    ],
                    terminator: Return {
                        pc: fallback_pc,
                        value: JitSlot::Scalar(5),
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![],
                    terminator: Branch {
                        condition: LessI32 {
                            lhs: 3,
                            rhs: Immediate(0),
                        },
                        yes: 3,
                        no: 4,
                    },
                },
                JitBlock {
                    parameters: Default::default(),
                    staged_entry: 0,
                    instructions: vec![Constant { dst: 6, bits: 1 }],
                    terminator: Jump {
                        target: 0,
                        kind: JumpKind::BackEdge(back_pc),
                    },
                },
                JitBlock {
                    parameters: Default::default(),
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

    // A negative input takes the ordinary back edge before restarting once.
    let (outcome, trace) = invoke_call(entry, &[a, b, u64::MAX], CallReply::Tail, None);
    assert_eq!(outcome, (JIT_STATUS_OK, b));
    assert_eq!(trace.calls, [(call_pc, [b, a, 0])]);
    let sites = if EXECUTION_CANCELLATION {
        vec![instruction(back_pc), called]
    } else {
        vec![called]
    };
    assert_eq!(trace.polls.sites, sites);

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
