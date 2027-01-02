use super::*;
use kagari_exec::jit::{FieldLayout, FieldShape, JitInstruction::Field, NativeEffect, Transfer};

#[repr(C)]
struct Trace {
    banks: JitBanks,
    polls: PollTrace,
    remembered: Vec<(*mut u8, u64)>,
}

unsafe extern "C" fn poll(runtime: *mut c_void, site: usize) -> i32 {
    // SAFETY: the invocation owns the trace, including its bank prefix.
    unsafe { &mut *runtime.cast::<Trace>() }.polls.record(site)
}

unsafe extern "C" fn remember(runtime: *mut c_void, parent: *mut u8) {
    // SAFETY: both fixtures write the first aligned payload word of a live
    // old parent. Observe that word at the barrier, not just on return.
    unsafe {
        let trace = &mut *runtime.cast::<Trace>();
        trace
            .remembered
            .push((parent, parent.cast::<u64>().add(1).read()));
        *parent |= heap::REMEMBERED;
        if *parent.add(heap::KIND) == heap::FIELDS {
            *parent &= !heap::BARRIER;
        }
    }
}

fn proxy_type() -> Ty {
    let module = ModuleIdentity::new("test", ["references"]).unwrap();
    Ty::host(
        DefinitionId::root(module)
            .and_then(|root| root.child(DefinitionKind::HostType, "Handle", 0))
            .unwrap(),
    )
}

fn buffer_writes(short_view: bool) -> JitBody {
    let element = proxy_type();
    let write = |pc, first, deferred| Primitive {
        pc,
        kind: InstalledOp::Write(ArrayKind::Ref),
        result: JitSlot::Empty,
        args: CallArgs {
            deferred,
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
        // The shorter bound permits both writes but must not locate the cards.
        instructions.push(BindArrayLength {
            root: 2,
            length: Immediate(129),
        });
    }
    // A failed second write must leave both staged roots for fault cleanup.
    instructions.extend([
        write(3, 0, true),
        StageRoot { src: 2, dst: 2 },
        StageRoot { src: 3, dst: 3 },
        write(5, 3, false),
    ]);
    JitBody {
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
    }
}

#[test]
fn installed_reference_writes_poll_before_bounds_and_dirty_each_physical_card() {
    assert_eq!(
        InstalledOp::Write(ArrayKind::Ref).effect(),
        NativeEffect::Store
    );
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(buffer_writes(false)), Some(buffer_writes(true))],
            JitTargets::Eager(2),
            &CancellationToken::default(),
        )
        .unwrap();
    let bounds = |pc| JitTrap::ArrayIndexOutOfBounds.status(pc).unwrap();
    let cancelled = |pc| {
        if EXECUTION_CANCELLATION {
            JIT_STATUS_CANCELLED
        } else {
            bounds(pc)
        }
    };
    for (len, current, indices, stop, expected, committed) in [
        (129, false, [0, 128], None, JIT_STATUS_ENGINE_FAULT, 0),
        (129, true, [0, 128], None, JIT_STATUS_OK, 2),
        (193, true, [0, 128], None, JIT_STATUS_OK, 2),
        (129, true, [u64::MAX, 128], Some(3), cancelled(3), 0),
        (129, true, [1 << 32, 128], None, bounds(3), 0),
        (129, true, [129, 128], None, bounds(3), 0),
        (129, true, [0, u64::MAX], Some(5), cancelled(5), 1),
        (129, true, [0, 129], None, bounds(5), 1),
    ] {
        let entry = image
            .entry(usize::from(len == 193))
            .unwrap()
            .select(current);
        let mut proxy = 0u64;
        let child = ptr::from_mut(&mut proxy).cast::<c_void>();
        let mut object = vec![0u64; len + 2];
        object[0] = ((len as u64) << 32)
            | ((ArrayKind::Ref as u64) << 16)
            | (u64::from(heap::ARRAY) << 8)
            | u64::from(heap::BARRIER | heap::LARGE);
        let mut after = object.clone();
        let receiver = object.as_mut_ptr().cast();
        let mut roots = [receiver, child, ptr::null_mut(), ptr::null_mut()];
        let mut scalars = [indices[0], indices[1], UNWRITTEN];
        let mut trace = Trace {
            banks: JitBanks {
                roots: roots.as_mut_ptr(),
                scalars: scalars.as_mut_ptr(),
                ..Default::default()
            },
            polls: PollTrace {
                sites: vec![],
                stop_at: stop.map(instruction),
            },
            remembered: vec![],
        };
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut trace).cast(),
            poll,
            unexpected_call,
            unexpected_effect,
            remember,
        );
        ctx.capacity = if current {
            JitCapacity::CURRENT
        } else {
            JitCapacity::RETAINED
        };
        ctx.cancel_flag = &REQUESTED;
        let mut out = UNWRITTEN;
        // SAFETY: the live Buffer includes all card bytes; the proxy is an
        // opaque rooted identity. Both entries have complete argument banks.
        let status = unsafe { entry.invoke(&mut ctx, indices.as_ptr(), &mut out) };
        assert_eq!(status, expected, "{indices:?} stop={stop:?}");
        assert_eq!(out, if committed == 2 { 128 } else { UNWRITTEN });
        assert_eq!(ctx.return_pc, if committed == 2 { 7 } else { usize::MAX });
        if current && EXECUTION_CANCELLATION {
            let sites = [instruction(3), instruction(5)];
            assert_eq!(
                trace.polls.sites,
                sites[..if committed == 0 { 1 } else { 2 }]
            );
        } else {
            assert!(trace.polls.sites.is_empty());
        }
        assert_eq!(scalars[2], if current { UNWRITTEN } else { indices[0] });
        if !current || committed == 1 {
            assert_eq!(roots[2..], [receiver, child]);
        } else {
            assert_eq!(roots[2..], [ptr::null_mut(); 2]);
        }
        if committed != 0 {
            after[0] |= u64::from(heap::REMEMBERED);
            after[1] = child.addr() as u64;
            after[len + 1] = 1;
            assert_eq!(trace.remembered, [(receiver.cast(), after[1])]);
        } else {
            assert!(trace.remembered.is_empty());
        }
        if committed == 2 {
            // Queuing the parent once does not cover a second destination card.
            after[129] = child.addr() as u64;
            after[len + 1] = 0x01_00_01;
        }
        assert_eq!(object, after);
    }
}

#[test]
fn reference_cell_store_remembers_the_same_parent_after_commit() {
    let element = proxy_type();
    let layout = FieldLayout {
        shape: FieldShape::Cell,
        refs: 1,
        scalars: 0,
        ordinal: 0,
    };
    let mut owner = host_module();
    let [entry] = compile(
        &mut owner,
        [JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa {
                homes: Box::new([Root(0), Root(1)]),
                ..Default::default()
            },
            overflow: Default::default(),
            slots: vec![],
            param_count: 0,
            ref_count: 2,
            refs: Box::new([SlotType::Cell(element.clone()), SlotType::Value(element)]),
            outgoing_refs: 0,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![Field {
                    pc: 1,
                    receiver: 0,
                    layout,
                    transfer: Transfer::WriteRoot(1),
                }],
                terminator: Return {
                    pc: 2,
                    value: JitSlot::Empty,
                },
            }],
        }],
    );
    let header = (1u64 << 32) | u64::from(heap::BARRIER);
    let mut proxies = [0u64; 2];
    let mut cell = [header, ptr::from_mut(&mut proxies[0]).addr() as u64];
    let parent = cell.as_mut_ptr().cast();
    let child = ptr::from_mut(&mut proxies[1]).cast();
    let mut roots = [parent, child];
    let mut trace = Trace {
        banks: JitBanks {
            roots: roots.as_mut_ptr(),
            ..Default::default()
        },
        polls: PollTrace {
            sites: vec![],
            stop_at: None,
        },
        remembered: vec![],
    };
    let mut ctx = isolated_context(ptr::from_mut(&mut trace).cast());
    ctx.remember = remember;
    assert_eq!(invoke_native(entry, &[], ctx).0, JIT_STATUS_OK);
    assert_eq!(
        cell,
        [
            (1u64 << 32) | u64::from(heap::REMEMBERED),
            child.addr() as u64
        ]
    );
    assert_eq!(trace.remembered, [(parent.cast(), cell[1])]);
    assert_eq!(roots, [parent, child]);
}
