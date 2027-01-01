use super::*;

#[test]
fn walker_observes_production_tail_word_only_after_successful_restart() {
    #[repr(C)]
    struct Trace {
        banks: JitBanks,
        ctx: *const JitVmCtx,
        distance: usize,
        observed: Vec<(usize, u64)>,
    }

    unsafe extern "C" fn observe(
        runtime: *mut c_void,
        pc: usize,
        _: *const u64,
        _: *mut u64,
    ) -> i32 {
        // SAFETY: the public Entry and its initialized scalar flag stay live
        // throughout this callback. Use only the installed FP-relative home.
        let trace = unsafe { &mut *runtime.cast::<Trace>() };
        let fp = unsafe { (*trace.ctx).entry_fp };
        let flag =
            unsafe { ptr::with_exposed_provenance::<u64>(fp - trace.distance).read_volatile() };
        trace.observed.push((pc, flag));
        if pc == 47 {
            JIT_STATUS_TAIL
        } else {
            JIT_STATUS_OK
        }
    }

    let mut body = calls::tail_body();
    body.blocks[4].instructions.push(Call(CallSite {
        pc: 53,
        target: CallTarget::Native(0),
        args: CallArgs::default(),
        self_tail: false,
        result: JitSlot::Empty,
    }));
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body)],
            JitTargets::Eager(1),
            &CancellationToken::default(),
        )
        .unwrap();
    let entry = image.entry(0).unwrap().select(false);
    let function = image
        .functions()
        .iter()
        .find(|f| f.part == Part::Entry)
        .unwrap();
    let distance = (function.frame_span - function.tail_slot.unwrap()) as usize;
    assert!(function.valid_stack_maps());
    assert!(
        function
            .returns
            .iter()
            .filter_map(|s| s.map.offsets(&function.wide_roots))
            .all(|mut roots| roots.next().is_none())
    );
    let mut ctx = isolated_context(ptr::null_mut());
    ctx.call = observe;
    let ctx_ptr = ptr::from_mut(&mut ctx);
    let mut trace = Trace {
        banks: JitBanks::default(),
        ctx: ctx_ptr,
        distance,
        observed: Vec::new(),
    };
    let mut out = UNWRITTEN;
    // SAFETY: one synchronous invocation with three initialized scalars.
    let status = unsafe {
        (*ctx_ptr).runtime = ptr::from_mut(&mut trace).cast();
        entry.invoke(ctx_ptr, [0, 0, 3].as_ptr(), &mut out)
    };
    assert_eq!(status, JIT_STATUS_OK);
    assert_eq!(trace.observed, [(47, 0), (53, 1)]);
}

#[test]
fn inlined_poll_does_not_inherit_the_restarted_cores_tail_word() {
    if !EXECUTION_CANCELLATION {
        return;
    }
    unsafe extern "C" fn restart(_: *mut c_void, pc: usize, _: *const u64, _: *mut u64) -> i32 {
        if pc == 47 {
            JIT_STATUS_TAIL
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }

    unsafe extern "C" fn cancel(_: *mut c_void, raw: usize) -> i32 {
        if matches!(
            PollSite::inlined(raw),
            Some((PollSite::Instruction(9), Some(_)))
        ) {
            return JitTrap::Cancelled.status(9).unwrap();
        }
        JIT_STATUS_OK
    }

    let direct = |pc, target| {
        Direct(Box::new(DirectCall {
            scalar_receiver: false,
            slot: None,
            captures: None,
            pc,
            target,
            result: JitSlot::Empty,
            args: CallArgs::default(),
        }))
    };
    let unit = |instructions| {
        Some(JitBody {
            ssa: NativeSsa::default(),
            overflow: Default::default(),
            slots: vec![],
            param_count: 0,
            refs: Box::default(),
            ref_count: 0,
            outgoing_refs: 0,
            outgoing_scalars: 0,
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions,
                terminator: Return {
                    pc: 12,
                    value: JitSlot::Empty,
                },
            }],
        })
    };
    let mut body = calls::tail_body();
    body.blocks[4].instructions.push(direct(52, 1));
    // A private caller forces production of the Core and C adapter.
    let mut outer = calls::tail_body();
    outer.ssa = NativeSsa {
        operands: Box::new([0, 1, 2]),
        ..scalars(&[0, 1, 2, 0])
    };
    outer.blocks = vec![JitBlock {
        parameters: Default::default(),
        staged_entry: 0,
        instructions: vec![Direct(Box::new(DirectCall {
            scalar_receiver: false,
            slot: None,
            captures: None,
            pc: 3,
            target: 0,
            result: JitSlot::Scalar(3),
            args: CallArgs {
                scalars: ScalarSnapshot {
                    base: 3,
                    first: 0,
                    count: 3,
                },
                ..Default::default()
            },
        }))],
        terminator: Return {
            pc: 6,
            value: JitSlot::Scalar(3),
        },
    }];
    let bodies = [
        Some(body),
        unit(vec![direct(9, 2)]),
        unit(vec![]),
        Some(outer),
    ];
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&bodies, JitTargets::Eager(4), &CancellationToken::default())
        .unwrap();
    assert!(
        image
            .functions()
            .iter()
            .any(|f| f.part == Part::Core && f.body == 0)
    );
    let mut banks = JitBanks::default();
    let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
    ctx.capacity = JitCapacity::CURRENT;
    ctx.stack_limit = 0;
    ctx.cancel_flag = &REQUESTED;
    ctx.poll = cancel;
    ctx.call = restart;
    let mut out = UNWRITTEN;
    // SAFETY: this invocation borrows only the three scalar inputs and the trace.
    let status = unsafe {
        image
            .entry(0)
            .unwrap()
            .select(true)
            .invoke(&mut ctx, [0, 0, 3].as_ptr(), &mut out)
    };
    assert_eq!(status, JitTrap::Cancelled.status(9).unwrap());
    assert_eq!(
        JitTrapOrigin::decode(ctx.trap_origin),
        Some(JitTrapOrigin {
            body: 1,
            caller_pc: 52
        })
    );
    assert_eq!((ctx.trap_tail_elided, out), (0, UNWRITTEN));
}
