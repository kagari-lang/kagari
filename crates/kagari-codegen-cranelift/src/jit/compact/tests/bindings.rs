mod length;
mod moving;
mod product;

use super::*;
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_codegen::compact::graph::{Binding, Graph};
use kagari_exec::{
    heap::{self, ArrayKind},
    jit::{
        Assumption, DirectCall, EnumOp, EnumPayload, InstalledOp, JitImage,
        JitInstruction::{BindArrayLength, Direct, Enum, Literal, Primitive},
        JitTrapOrigin, TagStorage,
        text::LiteralSource,
    },
    layout::{
        storage::{Domain, PackedEnum},
        transport::ScalarGroup,
    },
};

/// Exercise the fused loop a second time without a physical child frame.
/// Runtime must see both the parent's call and the child's taken edge.
pub(super) fn check_inlined_edge(callee: JitBody) {
    let parent = JitBody {
        ssa: NativeSsa {
            operands: Box::new([0, 1]),
            ..scalars(&[0, 1, 0])
        },
        outgoing_scalars: 2,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![Direct(Box::new(DirectCall {
                slot: None,
                captures: None,
                scalar_receiver: false,
                target: 1,
                pc: 17,
                args: CallArgs {
                    scalars: ScalarSnapshot {
                        first: 0,
                        base: 0,
                        count: 2,
                    },
                    ..Default::default()
                },
                result: JitSlot::Scalar(2),
            }))],
            terminator: Return {
                pc: 19,
                value: JitSlot::Scalar(2),
            },
        }],
        ..callee.clone()
    };
    let mut input = [Some(parent), Some(callee)];
    let graph = Graph::optimized(
        &input,
        Default::default(),
        Binding::Current,
        &CancellationToken::default(),
    )
    .unwrap();
    let mut owner = host_module();
    let [entry] = compile(&mut owner, [graph.bodies()[0].clone().unwrap()]);
    let (status, output, sites) = invoke(entry, &[0, 2], None);
    assert_eq!((status, output), (JIT_STATUS_OK, 2));
    if EXECUTION_CANCELLATION {
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0], instruction(17));
        assert_eq!(
            PollSite::inlined(sites[1]),
            Some((
                PollSite::ForLoopBackEdge(4),
                Some(JitTrapOrigin {
                    body: 1,
                    caller_pc: 17
                }),
            ))
        );
        assert_eq!(
            invoke(entry, &[0, 2], Some(sites[1])),
            (JIT_STATUS_CANCELLED, UNWRITTEN, sites)
        );
        // The child's address can exceed the packed poll lane even when
        // both input indices fit. Keep its physical call in that case.
        input[1].as_mut().unwrap().ssa.origin = Some(1 << 22);
        let graph = Graph::optimized(
            &input,
            Default::default(),
            Binding::Current,
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(matches!(
            graph.bodies()[0].as_ref().unwrap().blocks[0].instructions[0],
            Direct(ref site) if site.target == 1
        ));
        assert!(graph.bodies()[1].is_some());
    } else {
        assert!(sites.is_empty());
    }
}

#[test]
fn compact_jit_scalar_leaf_polls_once_on_the_selected_route() {
    let site = |pc, first, base, result| {
        Direct(Box::new(DirectCall {
            slot: None,
            captures: None,
            scalar_receiver: false,
            target: 0,
            pc,
            args: CallArgs {
                scalars: ScalarSnapshot {
                    first,
                    base,
                    count: 3,
                },
                ..Default::default()
            },
            result: JitSlot::Scalar(result),
        }))
    };
    let caller = JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        // The second branch overwrites slot one before its call.
        ssa: NativeSsa {
            homes: Box::new([0, 1, 2, 0, 1, 0, 0].map(Scalar)),
            operands: Box::new([0, 1, 2, 0, 4, 2]),
            ..NativeSsa::default()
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
                instructions: vec![site(40, 0, 4, 3)],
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
                    site(42, 3, 3, 5),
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
    };
    let sum = JitBody {
        slots: vec![I32; 3],
        param_count: 3,
        ref_count: 0,
        refs: Box::new([]),
        overflow: Default::default(),
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: NativeSsa {
            homes: Box::new([0, 1, 2, 0].map(Scalar)),
            ..Default::default()
        },
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![Numeric {
                pc: 7,
                op: ScalarOperation::Integer {
                    domain: IntegerType::I32,
                    op: IntegerBinaryOp::Add,
                },
                dst: 3,
                lhs: Slot(0),
                rhs: Some(Slot(1)),
            }],
            terminator: Return {
                pc: 8,
                value: JitSlot::Scalar(3),
            },
        }],
    };
    let input = [Some(sum), Some(caller)];
    let graph = Graph::optimized(
        &input,
        Default::default(),
        Binding::Current,
        &CancellationToken::default(),
    )
    .unwrap();
    let mut owner = host_module();
    let [fallback, entry] = compile(
        &mut owner,
        [
            graph.fallback(1).unwrap().clone(),
            graph.bodies()[1].clone().unwrap(),
        ],
    );
    let args = [3, 4, 0];
    let (outcome, trace) = invoke_call(fallback, &args, CallReply::Scalar(99), None);
    assert_eq!(outcome, (JIT_STATUS_OK, 99));
    assert_eq!(trace.calls, [(40, args)]);
    assert_eq!(trace.polls.sites, [instruction(40)]);

    // The current activation may substitute either leaf. Its caller
    // already owns every input, even at a nonzero offset.
    let current = |args: &[u64], reply, stop_at| {
        invoke_with_permission(entry, args, reply, stop_at, JitCapacity::CURRENT)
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

    // A trap in the expanded leaf does not replay argument evaluation.
    let args = [i32::MAX as u64, 8, 5];
    let (outcome, trace) = current(&args, CallReply::Scalar(99), None);
    assert!(trace.calls.is_empty());
    assert_eq!(outcome, (JitTrap::Overflow.status(7).unwrap(), UNWRITTEN));
    let (outcome, trace) = invoke_call(fallback, &args, CallReply::Scalar(i32::MIN as u64), None);
    assert_eq!(trace.calls, [(42, [args[0], 4, args[2]])]);
    assert_eq!(trace.polls.sites, [called]);
    assert_eq!(outcome, (JitTrap::Overflow.status(43).unwrap(), UNWRITTEN));
}

#[test]
fn compact_jit_direct_return_cannot_supply_a_faulting_callers_pc() {
    #[repr(C)]
    struct Trace {
        banks: JitBanks,
        ctx: *const JitVmCtx,
        miss: Option<(usize, bool, u64)>,
    }

    unsafe extern "C" fn reject_call(
        runtime: *mut c_void,
        pc: usize,
        args: *const u64,
        _: *mut u64,
    ) -> i32 {
        // SAFETY: both callers provide one evaluated Boolean. Null selects
        // the public bank's outgoing word instead of a stack snapshot.
        let trace = unsafe { &mut *runtime.cast::<Trace>() };
        let word = if args.is_null() {
            unsafe { trace.banks.scalars.add(1).read() }
        } else {
            unsafe { args.read() }
        };
        trace.miss = Some((pc, args.is_null(), word));
        JIT_STATUS_ENGINE_FAULT
    }

    // A different table must enter the child and expose its own literal slot.
    unsafe extern "C" fn reject_literal(runtime: *mut c_void, pc: usize) -> i32 {
        // SAFETY: the synchronous invocation lends the trace and context.
        let trace = unsafe { &*runtime.cast::<Trace>() };
        let roots = unsafe { (*trace.ctx).frame_roots };
        if pc == 18 && !roots.is_null() && roots != trace.banks.roots {
            JIT_STATUS_CANCELLED
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }

    let leaf = JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            literal_owner: Some(42),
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
                    dst: 1,
                    source: LiteralSource::Table(0),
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
        scalar_receiver: false,
        slot: None,
        captures: None,
        pc: 3,
        target: 0,
        result: JitSlot::Empty,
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
            // The child's stack slot must not overwrite parent root zero.
            instructions.push(CopyRoot { src: 0, dst: 2 });
        }
        JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa {
                homes: if banked {
                    Box::new([Root(0), Scalar(0), Root(1)])
                } else {
                    Box::new([Scalar(0)])
                },
                operands: Box::new([value]),
                ..NativeSsa::default()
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
            &[
                Some(leaf),
                Some(parent(false)),
                None,
                Some(parent(true)),
                None,
            ],
            JitTargets::Eager(5),
            &CancellationToken::default(),
        )
        .unwrap();
    // A sparse publication must still identify the banked caller by body 3.
    let banked = image
        .functions()
        .iter()
        .find(|f| f.body == 3)
        .unwrap()
        .start;
    let bounds = |image: &JitImage| {
        [0, 1, 3].map(|body| {
            [false, true].map(|active| image.entry(body).unwrap().select(active).stack_bytes())
        })
    };
    let (text, stack, tables) = (image.code_bytes(), bounds(&image), image.table_bytes());
    let image = image.into_sparse();
    assert_eq!((image.body_count(), image.entry_count()), (5, 3));
    assert_eq!(image.assumptions(3).unwrap(), &[Assumption::Private(0)]);
    assert!(image.entry(2).is_none() && image.entry(4).is_none() && image.entry(5).is_none());
    assert!(image.table_bytes() < tables);
    assert_eq!((image.code_bytes(), bounds(&image)), (text, stack));
    assert_eq!(image.instruction_owner(banked).unwrap().body, 3);
    assert!(stack.into_iter().flatten().all(|bound| bound > 0));
    let mut roots = [ptr::null_mut(); 2];
    let mut scalars = [0u64; 2];
    let mut banks = JitBanks {
        roots: roots.as_mut_ptr(),
        scalars: scalars.as_mut_ptr(),
        ..JitBanks::default()
    };
    let table = [1_u64, 0];
    // Runtime reaches this same child through its C adapter. Neither
    // a Unit success nor a trap supplies a scalar result.
    for (flag, expected, pc) in [
        (0, JitTrap::Trap.status(23).unwrap(), usize::MAX),
        (1, JIT_STATUS_OK, 19),
    ] {
        let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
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
    let current = JitCapacity::CURRENT;
    let trap = JitTrap::Trap.status(5).unwrap();
    let unknown = usize::MAX;
    // Permission and physical headroom are independent, including on a
    // banked miss that must replay the evaluated scalar in the public bank.
    for (caller, owner, permission, limit, count, status) in [
        (1, 42, JitCapacity::INACTIVE, 0, 0, JIT_STATUS_ENGINE_FAULT),
        (1, 42, JitCapacity::RETAINED, 0, 0, JIT_STATUS_ENGINE_FAULT),
        (1, 42, current, unknown, 0, JIT_STATUS_ENGINE_FAULT),
        (3, 42, current, unknown, 0, JIT_STATUS_ENGINE_FAULT),
        (1, 41, current, 0, 1, JIT_STATUS_CANCELLED),
        (1, 42, current, 0, 1, trap),
        (3, 42, current, 0, 1, trap),
    ] {
        let entry = image.entry(caller).unwrap();
        roots = [held, ptr::null_mut()];
        scalars = [UNWRITTEN; 2];
        let mut trace = Trace {
            banks: JitBanks {
                roots: roots.as_mut_ptr(),
                scalars: scalars.as_mut_ptr(),
                ..JitBanks::default()
            },
            ctx: ptr::null(),
            miss: None,
        };
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut trace).cast(),
            unexpected_poll,
            reject_call,
            reject_literal,
            unexpected_remember,
        );
        ctx.stack_limit = limit;
        ctx.capacity = permission;
        ctx.constants = table.as_ptr().cast();
        ctx.constant_owner = owner;
        let ctx_ptr = ptr::from_mut(&mut ctx);
        trace.ctx = ctx_ptr;
        let mut out = UNWRITTEN;
        let replay = (3, caller == 3, 1);
        if count != 0 {
            // A retained invocation has the same headroom and literal
            // owner but cannot enter the defining image's framed child.
            // SAFETY: the banks cover both routes. The bridge rejects.
            let rebound = unsafe { entry.select(false).invoke(ctx_ptr, [].as_ptr(), &mut out) };
            assert_eq!((rebound, ctx.direct_entries), (JIT_STATUS_ENGINE_FAULT, 0));
            assert_eq!(trace.miss.take(), Some(replay));
            assert_eq!((out, ctx.return_pc), (UNWRITTEN, usize::MAX));
            scalars[1] = UNWRITTEN;
        }
        // SAFETY: the live image, context, table and complete caller banks
        // outlast the call. Only the child can reach the literal callback.
        let actual = unsafe { entry.select(true).invoke(ctx_ptr, [].as_ptr(), &mut out) };
        assert_eq!(actual, status);
        assert_eq!(ctx.return_pc, usize::MAX);
        assert_eq!(out, UNWRITTEN);
        assert_eq!(ctx.direct_entries, counted_private(count));
        assert_eq!(trace.miss, (count == 0).then_some(replay));
        let copied = caller == 3 && count != 0;
        assert_eq!(roots, [held, if copied { held } else { ptr::null_mut() }]);
        let replayed = caller == 3 && count == 0;
        assert_eq!(scalars[1], if replayed { 1 } else { UNWRITTEN });
    }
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
    let body = JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([Scalar(0), Root(0), Root(32), Scalar(1)]),
            operands: Box::new([0, 2]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![U64, I32],
        param_count: 1,
        ref_count: 1,
        refs: vec![SlotType::Value(buffer(Ty::builtin(BuiltinType::I16))); 33].into_boxed_slice(),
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
                Primitive {
                    pc: 3,
                    kind: InstalledOp::Read(ArrayKind::I16),
                    result: JitSlot::Scalar(3),
                    args: CallArgs {
                        deferred: true,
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
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body)],
            JitTargets::Eager(1),
            &CancellationToken::default(),
        )
        .unwrap();
    let entry = image.entry(0).unwrap();
    let header = (2u64 << 32) | ((ArrayKind::I16 as u64) << 16) | (u64::from(heap::ARRAY) << 8);
    let mut object = [header, 0xff80_0001u64];
    let ptr = object.as_mut_ptr().cast();
    let wide = (1u64 << 32) + 1;
    for (current, index, expected) in [
        (false, 1, JIT_STATUS_ENGINE_FAULT),
        (false, wide, JIT_STATUS_ENGINE_FAULT),
        (
            true,
            wide,
            JitTrap::ArrayIndexOutOfBounds.status(3).unwrap(),
        ),
        (true, 1, JIT_STATUS_OK),
    ] {
        let mut roots = [ptr::null_mut(); 66];
        roots[0] = ptr;
        let mut scalars = [index, 0, UNWRITTEN];
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
            ..JitBanks::default()
        };
        let mut context = isolated_context(ptr::from_mut(&mut banks).cast());
        context.capacity = if current {
            JitCapacity::CURRENT
        } else {
            JitCapacity::RETAINED
        };
        let mut out = UNWRITTEN;
        // SAFETY: both entries have a live owner and complete local and
        // staged banks. The single checked argument addresses a live Buffer.
        let status = unsafe {
            entry
                .select(current)
                .invoke(&mut context, [index].as_ptr(), &mut out)
        };
        assert_eq!(status, expected);
        let success = status == JIT_STATUS_OK;
        assert_eq!(out, if success { (-128i64) as u64 } else { UNWRITTEN });
        assert_eq!(context.return_pc, if success { 5 } else { usize::MAX });
        // Only the general route stages the original arguments. A
        // terminal failure retains the initialized high root for cleanup.
        assert_eq!(scalars[2], if current { UNWRITTEN } else { index });
        assert_eq!(roots[0], ptr);
        assert_eq!(roots[1..32], [ptr::null_mut(); 31]);
        assert_eq!(roots[32], ptr);
        assert_eq!(roots[33], if current { ptr::null_mut() } else { ptr });
        assert_eq!(roots[34..65], [ptr::null_mut(); 31]);
        assert_eq!(roots[65], if success { ptr::null_mut() } else { ptr });
    }
}

#[test]
fn installed_packed_buffer_preserves_a_committed_write_on_later_read_fault() {
    // Reserving the vacancy code pushes the final empty variant into a
    // second byte. Its root immediate and physical code differ.
    let layout = PackedEnum::new(256, None).unwrap();
    let element = Ty::enumeration(NominalTy {
        declaration: DefinitionId::root(ModuleIdentity::new("test", ["packed"]).unwrap())
            .and_then(|module| module.child(DefinitionKind::Enum, "Code", 0))
            .unwrap(),
        arguments: Vec::new(),
        associated_types: Default::default(),
    });
    let access = |pc, kind, result, first, roots| Primitive {
        pc,
        kind,
        result,
        args: CallArgs {
            deferred: true,
            ref_base: 3,
            roots,
            scalars: ScalarSnapshot {
                base: 2,
                first,
                count: 1,
            },
        },
    };
    let body = JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([Scalar(0), Scalar(1), Root(0), Root(1), Root(2)]),
            operands: Box::new([0, 2, 3, 1, 2]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![U64, U64],
        param_count: 2,
        ref_count: 2,
        refs: Box::new([
            SlotType::Value(buffer(element.clone())),
            SlotType::Value(element.clone()),
            SlotType::Value(element),
        ]),
        outgoing_refs: 2,
        outgoing_scalars: 1,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![
                access(3, InstalledOp::WritePacked(layout), JitSlot::Empty, 0, 2),
                access(5, InstalledOp::ReadPacked(layout), JitSlot::Root(4), 3, 1),
            ],
            terminator: Return {
                pc: 7,
                value: JitSlot::Root(4),
            },
        }],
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
    let header = (4u64 << 32) | ((ArrayKind::U16 as u64) << 16) | (u64::from(heap::ARRAY) << 8);
    let last = ptr::without_provenance_mut((255 << heap::TAG_SHIFT) | heap::INLINE);
    let wide = (1u64 << 32) + 1;
    for (write, read, status) in [
        (1, 1, JIT_STATUS_OK),
        (1, 0, JitTrap::Trap.status(5).unwrap()),
        (1, wide, JitTrap::ArrayIndexOutOfBounds.status(5).unwrap()),
        (wide, 1, JitTrap::ArrayIndexOutOfBounds.status(3).unwrap()),
    ] {
        let mut object = [header, 1 << 32];
        let mut roots = [ptr::null_mut(); 5];
        roots[0] = object.as_mut_ptr().cast();
        roots[1] = last;
        let mut scalars = [write, read, UNWRITTEN];
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
            ..JitBanks::default()
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
        ctx.capacity = JitCapacity::CURRENT;
        let mut out = UNWRITTEN;
        // SAFETY: the Buffer, two input roots and complete banks remain live.
        // The return PC identifies the root destination on success.
        let actual = unsafe { entry.invoke(&mut ctx, [write, read].as_ptr(), &mut out) };
        assert_eq!((actual, out), (status, UNWRITTEN));
        let success = actual == JIT_STATUS_OK;
        assert_eq!(ctx.return_pc, if success { 7 } else { usize::MAX });
        assert_eq!(roots[2], if success { last } else { ptr::null_mut() });
        assert_eq!(
            object[1],
            (1 << 32) | if write == 1 { 256 << 16 } else { 0 }
        );
    }
}

#[test]
fn wide_buffer_copy_replays_both_words_through_the_retained_entry() {
    const PAYLOAD: u64 = 0x9234_5678_90ab_cdef;

    #[repr(C)]
    struct Buffer {
        header: u64,
        bytes: [u8; 36],
    }

    unsafe extern "C" fn replay(
        runtime: *mut c_void,
        pc: usize,
        args: *const u64,
        out: *mut u64,
    ) -> i32 {
        // SAFETY: the caller lends two root slots and seven scalar words.
        let banks = unsafe { &mut *runtime.cast::<JitBanks>() };
        let [local, staged] = unsafe { banks.roots.cast::<[*mut c_void; 2]>().read() };
        if !args.is_null() || local.is_null() || local != staged {
            return JIT_STATUS_ENGINE_FAULT;
        }
        match pc {
            3 if unsafe { *banks.scalars.add(4) } == 1 => {
                // SAFETY: consume the staged receiver and fill the successful
                // two-word reply. The second call must stage the receiver again.
                unsafe {
                    banks.roots.add(1).write(ptr::null_mut());
                    out.cast::<[u64; 2]>().write([0, PAYLOAD]);
                }
                JIT_STATUS_OK
            }
            5 => JIT_STATUS_CANCELLED,
            _ => JIT_STATUS_ENGINE_FAULT,
        }
    }

    let access = |pc, kind, result, first, count| Primitive {
        pc,
        kind,
        result,
        args: CallArgs {
            deferred: true,
            ref_base: 1,
            roots: 1,
            scalars: ScalarSnapshot {
                base: 4,
                first,
                count,
            },
        },
    };
    let element = binding::option(Ty::builtin(BuiltinType::I64));
    let body = JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            // The tag and payload occupy adjacent homes in reverse SSA order.
            homes: Box::new([Scalar(0), Scalar(1), Root(0), Scalar(3), Scalar(2)]),
            operands: Box::new([0, 2, 1, 4, 3, 2]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![U64, U64, U64, I64],
        param_count: 2,
        ref_count: 1,
        refs: Box::new([SlotType::Value(buffer(element))]),
        outgoing_refs: 1,
        outgoing_scalars: 3,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![
                access(
                    3,
                    InstalledOp::Read(ArrayKind::Wide),
                    JitSlot::Group(ScalarGroup::Two([4, 3]), None),
                    0,
                    1,
                ),
                access(5, InstalledOp::Write(ArrayKind::Wide), JitSlot::Empty, 2, 3),
            ],
            terminator: Return {
                pc: 7,
                value: JitSlot::Scalar(3),
            },
        }],
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body)],
            JitTargets::Eager(1),
            &CancellationToken::default(),
        )
        .unwrap();
    let entry = image.entry(0).unwrap();
    for (current, from, status) in [
        (true, 1, JIT_STATUS_OK),
        (true, 0, JitTrap::Trap.status(3).unwrap()),
        (false, 1, JIT_STATUS_CANCELLED),
    ] {
        let mut object = Buffer {
            header: (4u64 << 32) | ((ArrayKind::Wide as u64) << 16) | (u64::from(heap::ARRAY) << 8),
            bytes: [0; 36],
        };
        object.bytes[9..17].copy_from_slice(&PAYLOAD.to_ne_bytes());
        object.bytes[17] = 1;
        let mut roots = [ptr::from_mut(&mut object).cast(), ptr::null_mut()];
        let mut scalars = [
            from, 3, UNWRITTEN, UNWRITTEN, UNWRITTEN, UNWRITTEN, UNWRITTEN,
        ];
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
            ..JitBanks::default()
        };
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            replay,
            unexpected_effect,
            unexpected_remember,
        );
        ctx.capacity = if current {
            JitCapacity::CURRENT
        } else {
            JitCapacity::RETAINED
        };
        let mut out = UNWRITTEN;
        // SAFETY: both entries have complete banks and a live four-slot Buffer.
        let actual = unsafe {
            entry
                .select(current)
                .invoke(&mut ctx, [from, 3].as_ptr(), &mut out)
        };
        assert_eq!(actual, status);
        if status == JIT_STATUS_OK {
            assert_eq!(out, PAYLOAD);
            assert_eq!(object.bytes[27..], object.bytes[9..18]);
        } else {
            assert_eq!(out, UNWRITTEN);
            assert_eq!(object.bytes[27..], [0; 9]);
        }
        assert_eq!(
            scalars[4..],
            if current {
                [UNWRITTEN; 3]
            } else {
                [3, 0, PAYLOAD]
            }
        );
    }
}

unsafe extern "C" fn remember_buffer(runtime: *mut c_void, parent: *mut u8) {
    // SAFETY: this test installs a single Buffer. Its unused reservation
    // ceiling counts cold entries and its first byte owns the log bit.
    unsafe {
        (*runtime.cast::<JitBanks>()).ceiling += 1;
        *parent |= heap::REMEMBERED;
    }
}

#[test]
fn installed_buffer_checks_retention_before_committing_a_reference() {
    check_buffer_store(129, false);
    // Inject a shorter bound into the synthetic lowering input. Both
    // stores are legal in this view. Its end is still a physical slot.
    check_buffer_store(193, true);
}

fn check_buffer_store(len: usize, short_view: bool) {
    let mut owner = host_module();
    let element = Ty::array(Box::new(Ty::builtin(BuiltinType::String)));
    let write = |pc, first| Primitive {
        pc,
        kind: InstalledOp::Write(ArrayKind::Ref),
        result: JitSlot::Empty,
        args: CallArgs {
            deferred: true,
            ref_base: 2,
            roots: 2,
            scalars: ScalarSnapshot {
                base: 2,
                first,
                count: 1,
            },
        },
    };
    let mut instructions = Vec::new();
    if short_view {
        instructions.push(BindArrayLength {
            root: 2,
            length: Immediate(129),
        });
    }
    instructions.extend([write(3, 0), write(5, 3)]);
    let [entry] = compile(
        &mut owner,
        [JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa {
                homes: Box::new([Scalar(0), Scalar(1), Root(0), Root(1)]),
                operands: Box::new([0, 2, 3, 1, 2, 3]),
                ..NativeSsa::default()
            },
            overflow: Default::default(),
            slots: vec![U64, U64],
            param_count: 2,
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
                instructions,
                terminator: Return {
                    pc: 7,
                    value: JitSlot::Scalar(1),
                },
            }],
        }],
    );
    let header = ((ArrayKind::Ref as u64) << 16) | (u64::from(heap::ARRAY) << 8);
    let mut empty = header;
    let child = ptr::from_mut(&mut empty).cast::<c_void>();
    for clear in [false, true] {
        let mut object = vec![0u64; len + 2];
        object[0] = header | ((len as u64) << 32) | u64::from(heap::BARRIER | heap::LARGE);
        let initial = object[0];
        let receiver = object.as_mut_ptr().cast();
        let mut roots = [receiver, child, ptr::null_mut(), ptr::null_mut()];
        let mut scalars = [0, 0, UNWRITTEN];
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
            ..JitBanks::default()
        };
        let context = |banks: &mut JitBanks| {
            let mut context = JitVmCtx::new(
                ptr::from_mut(banks).cast(),
                unexpected_poll,
                unexpected_call,
                unexpected_effect,
                remember_buffer,
            );
            context.capacity = JitCapacity::CURRENT;
            context.no_host_handles = u8::from(clear);
            context
        };
        let result = invoke_native(entry, &[0, 128], context(&mut banks));
        if clear {
            assert_eq!(result, (JIT_STATUS_OK, 128));
            assert_eq!(object[1], child.addr() as u64);
            assert_eq!(roots[2..], [ptr::null_mut(); 2]);
            assert_eq!(object[0], initial | u64::from(heap::REMEMBERED));
            // Both stores are in one block. The first append suppresses a
            // second callback but cannot cover the other destination card.
            assert_eq!(object[129], child.addr() as u64);
            assert!(object[130..len + 1].iter().all(|&v| v == 0));
            assert_eq!(object[len + 1], 0x01_00_01);
            assert_eq!(banks.ceiling, 1);
        } else {
            // Even on a hit for all other guards the canonical adapter must
            // see both original inputs and an unchanged destination.
            assert_eq!(result, (JIT_STATUS_ENGINE_FAULT, UNWRITTEN));
            assert_eq!(object[0], initial);
            assert!(object[1..].iter().all(|&v| v == 0));
            assert_eq!(banks.ceiling, 0);
            assert_eq!(scalars[2], 0);
            assert_eq!(roots[2..], [receiver, child]);
        }
    }
}

#[test]
fn nested_projection_checks_the_parent_and_preserves_a_staged_child() {
    let mut owner = host_module();
    let module = DefinitionId::root(ModuleIdentity::new("test", ["nested"]).unwrap()).unwrap();
    let slot = |name| {
        SlotType::Value(Ty::enumeration(NominalTy {
            declaration: module.child(DefinitionKind::Enum, name, 0).unwrap(),
            arguments: Vec::new(),
            associated_types: Default::default(),
        }))
    };
    let child = PackedEnum::new(3, Some((1, Domain::Char))).unwrap();
    let wrap = |pc, dst, deferred| Enum {
        pc,
        dst,
        operation: EnumOp::Construct {
            tag: 1,
            payload: EnumPayload::Nested {
                child,
                args: CallArgs {
                    deferred,
                    ref_base: 5,
                    roots: 1,
                    ..CallArgs::default()
                },
            },
        },
    };
    let [entry] = compile(
        &mut owner,
        [JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa {
                homes: Box::new([0, 1, 2, 3, 4, 2, 0].map(Root)),
                operands: Box::new([2]),
                ..NativeSsa::default()
            },
            overflow: Default::default(),
            slots: vec![],
            param_count: 0,
            ref_count: 2,
            refs: Box::new([
                slot("Outer"),
                slot("Child"),
                slot("Child"),
                slot("Outer"),
                slot("Child"),
            ]),
            outgoing_refs: 1,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![
                    Enum {
                        pc: 2,
                        dst: 2,
                        operation: EnumOp::Nested {
                            receiver: 0,
                            tag: 1,
                            child,
                        },
                    },
                    // The first use follows the local recovery join. A raw
                    // code defined only on the hit edge cannot reach it.
                    wrap(3, 3, true),
                    CopyRoot { src: 2, dst: 4 },
                    StageRoot { src: 2, dst: 5 },
                    CopyRoot { src: 1, dst: 5 },
                    wrap(7, 6, false),
                ],
                terminator: Return {
                    pc: 8,
                    value: JitSlot::Root(6),
                },
            }],
        }],
    );
    let empty = ptr::without_provenance_mut(heap::INLINE);
    let payload = |rank: usize| {
        ptr::without_provenance_mut(
            heap::INLINE
                | heap::HAS_PAYLOAD
                | (1 << heap::TAG_SHIFT)
                | (rank << heap::PAYLOAD_SHIFT),
        )
    };
    // Rank zero carries the first empty child. The two Unicode scalars
    // bracketing the surrogate range occupy adjacent ranks.
    for (parent, projected) in [
        (empty, ptr::null_mut()),
        (payload(0), empty),
        (payload(0xd800), payload(0xd7ff)),
        (payload(0xd801), payload(0xe000)),
        (
            payload(0x10f801),
            ptr::without_provenance_mut(heap::INLINE | (2 << heap::TAG_SHIFT)),
        ),
    ] {
        let mut roots = [
            parent,
            empty,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        ];
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            ..JitBanks::default()
        };
        let ctx = isolated_context(ptr::from_mut(&mut banks).cast());
        let result = invoke_native(entry, &[], ctx);
        assert_eq!(roots[0], parent);
        if parent == empty {
            assert_eq!(result, (JIT_STATUS_ENGINE_FAULT, UNWRITTEN));
            assert_eq!(roots[2..], [ptr::null_mut(); 4]);
        } else {
            assert_eq!(result, (JIT_STATUS_OK, UNWRITTEN));
            assert_eq!(roots[2..], [empty, parent, projected, ptr::null_mut()]);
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
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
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
        let ctx = isolated_context(ptr::from_mut(&mut banks).cast());
        assert_eq!(invoke_native(entry, &[], ctx), (JIT_STATUS_OK, ordinal));
    }
}
