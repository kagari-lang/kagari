use super::*;

fn choose_root(export: LeafExport) -> JitBody {
    let exit = |pc, src, dst| JitBlock {
        parameters: Default::default(),
        staged_entry: 0,
        instructions: vec![CopyRoot { src, dst }],
        terminator: Return {
            pc,
            value: JitSlot::Root(dst),
        },
    };
    JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: Some(export),
        ssa: NativeSsa {
            homes: Box::new([Scalar(0), Root(0), Root(1), Root(3), Root(2)]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![Bool],
        param_count: 1,
        ref_count: 2,
        refs: tag_slots(4),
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
            exit(4, 1, 3),
            exit(7, 2, 4),
        ],
    }
}

#[test]
fn leaf_adapter_publishes_only_the_selected_reference_home() {
    let body = choose_root(LeafExport::Slot(0));
    // A group adds a reply address without displacing either root input.
    // Only the leaf adapter can decode the selected home from the high word.
    let mut mixed = body.clone();
    mixed.export_leaf = Some(LeafExport::Slot(1));
    mixed.group_result = Some(GroupResult {
        words: ScalarGroup::One([I32]),
        root: true,
    });
    let bits = (-17i32) as u64;
    mixed.slots.push(I32);
    mixed.ssa.homes = Box::new([Scalar(0), Root(0), Root(1), Root(3), Root(2), Scalar(1)]);
    mixed.blocks[0].instructions.push(Constant { dst: 5, bits });
    for block in &mut mixed.blocks {
        if let Return { value, .. } = &mut block.terminator
            && let JitSlot::Root(id) = *value
        {
            *value = JitSlot::Group(ScalarGroup::One([5]), Some(id));
        }
    }
    let closure = choose_root(LeafExport::Closure {
        signature: 1,
        tag: 1,
        refs: 1,
        scalars: 1,
    });
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body), Some(mixed), Some(closure)],
            JitTargets::Eager(3),
            &CancellationToken::default(),
        )
        .unwrap();
    let left = ptr::without_provenance_mut(5);
    let right = ptr::without_provenance_mut(9);
    let empty = ptr::null_mut();
    for index in 0..3 {
        let entry = image.entry(index).unwrap();
        assert!(entry.leaf().is_some());
        for (flag, pc, expected) in [(1, 4, [empty, left]), (0, 7, [right, empty])] {
            let mut roots = [left, right, empty, empty];
            let mut banks = JitBanks {
                roots: roots.as_mut_ptr(),
                ..JitBanks::default()
            };
            let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
            let mut out = [UNWRITTEN; 3];
            // SAFETY: four slots hold both inputs and destinations. The
            // disjoint reply covers one scalar and the completion marker.
            let status = unsafe {
                entry
                    .select(true)
                    .invoke(&mut ctx, [flag].as_ptr(), out.as_mut_ptr())
            };
            assert_eq!((status, ctx.return_pc), (JIT_STATUS_OK, pc));
            assert_eq!(
                out,
                if index == 1 {
                    [bits, 5, UNWRITTEN]
                } else {
                    [UNWRITTEN; 3]
                }
            );
            assert_eq!(roots[2..], expected);
        }
    }
}

#[test]
fn a_retained_interface_call_distinguishes_slot_zero_from_a_native_method() {
    unsafe extern "C" fn lookup(
        rows: *const c_void,
        app: u32,
        ancestor: u32,
        ordinal: u32,
    ) -> usize {
        if (app, ancestor, ordinal) != (17, 2, 3) {
            return usize::MAX;
        }
        // SAFETY: each invocation lends its one selected row.
        unsafe { *rows.cast::<usize>() }
    }

    unsafe extern "C" fn replay(_: *mut c_void, pc: usize, _: *const u64, _: *mut u64) -> i32 {
        if pc == 12 {
            JIT_STATUS_CANCELLED
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }

    let leaf = JitBody {
        overflow: Default::default(),
        group_result: None,
        scalar_receiver: true,
        export_leaf: Some(LeafExport::Slot(0)),
        slots: vec![I32],
        param_count: 1,
        ref_count: 0,
        refs: Box::default(),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: scalars(&[0]),
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![],
            terminator: Return {
                pc: 1,
                value: JitSlot::Scalar(0),
            },
        }],
    };
    let mut caller = leaf.clone();
    caller.scalar_receiver = false;
    caller.export_leaf = None;
    caller.ref_count = 1;
    caller.refs = tag_slots(1);
    caller.param_count = 0;
    caller.ssa.homes = Box::new([Root(0), Scalar(0)]);
    let call = |result| {
        Call(CallSite {
            pc: 12,
            target: CallTarget::Interface {
                receiver: 0,
                implementation: None,
                ancestor: 2,
                method: 3,
            },
            self_tail: false,
            args: Default::default(),
            result,
        })
    };
    let mut managed = caller.clone();
    managed.refs = tag_slots(2);
    managed.slots.clear();
    managed.ssa.homes = Box::new([Root(0), Root(1)]);
    managed.blocks[0].instructions.push(call(JitSlot::Root(1)));
    managed.blocks[0].terminator = Return {
        pc: 14,
        value: JitSlot::Root(1),
    };
    caller.blocks[0].terminator = Return {
        pc: 14,
        value: JitSlot::Scalar(1),
    };
    let mut grouped = caller.clone();
    grouped.blocks[0]
        .instructions
        .push(call(JitSlot::Group(ScalarGroup::One([1]), None)));
    caller.blocks[0].instructions.push(call(JitSlot::Scalar(1)));
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(leaf), Some(caller), Some(managed), Some(grouped)],
            JitTargets::Eager(4),
            &CancellationToken::default(),
        )
        .unwrap();
    // Inspect the emitted calls rather than executing a mismatched ABI.
    // Even a one-word group needs a reply pointer; a managed root does not.
    let has = |body, transition| {
        image
            .functions()
            .iter()
            .any(|f| f.body == body && f.returns.iter().any(|site| site.transition == transition))
    };
    for body in 1..=3 {
        assert!(has(body, Transition::Call(12)));
    }
    assert_eq!(
        [1, 2, 3].map(|body| has(body, Transition::Private(12))),
        [true, false, false]
    );
    let entry = image.entry(1).unwrap();
    assert!(image.assumptions(1).unwrap().is_empty());
    let mut page = [JitLeafBinding::default(); 64];
    page[0].function = Some(image.entry(0).unwrap().leaf().unwrap().0);
    let directory = sparse_directory(&page, [127; 4]);
    for (slot, expected) in [
        (0usize, (JIT_STATUS_OK, 42)),
        (u32::MAX as usize - 63, (JIT_STATUS_OK, 42)),
        (u32::MAX as usize - 127, (JIT_STATUS_CANCELLED, UNWRITTEN)),
        (96 * 64, (JIT_STATUS_CANCELLED, UNWRITTEN)),
        (usize::MAX, (JIT_STATUS_CANCELLED, UNWRITTEN)),
    ] {
        let header = (17u64 << 32)
            | (u64::from(heap::INTERFACE_SCALAR) << 16)
            | (u64::from(heap::INTERFACE) << 8);
        let mut boxed = [header, 42];
        let mut root = boxed.as_mut_ptr().cast();
        let mut banks = JitBanks {
            roots: &mut root,
            ..Default::default()
        };
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_poll,
            replay,
            unexpected_effect,
            unexpected_remember,
        );
        ctx.stack_limit = 0;
        ctx.binding_stack_bound = image.entry(0).unwrap().leaf().unwrap().1;
        ctx.capacity = JitCapacity::RETAINED;
        ctx.bindings = directory[0].as_ptr();
        ctx.method_rows = ptr::from_ref(&slot).cast();
        ctx.method_slot = Some(lookup);
        let mut out = UNWRITTEN;
        // SAFETY: the box, selected row and scalar receiver leaf remain live.
        let status = unsafe { entry.select(false).invoke(&mut ctx, [].as_ptr(), &mut out) };
        assert_eq!((status, out), expected);
    }
}

#[test]
fn unpredicted_terminal_closure_borrows_captures_across_adoptions() {
    let leaf = choose_root(LeafExport::Closure {
        signature: 7,
        tag: 65,
        refs: 1,
        scalars: 1,
    });
    // A framed prediction is tested first. Its image mismatch must not
    // block an unpredicted terminal leaf with the same signature.
    let mut framed = leaf.clone();
    framed.export_leaf = None;
    framed.ref_count = 1;
    framed.blocks.truncate(1);
    framed.blocks[0].terminator = Return {
        pc: 2,
        value: JitSlot::Root(1),
    };
    framed.blocks[0].instructions.push(Effect {
        pc: 1,
        inputs: [JitSlot::Empty; 3],
        output: JitSlot::Empty,
    });
    let args = CallArgs {
        deferred: false,
        ref_base: 2,
        roots: 1,
        scalars: ScalarSnapshot::default(),
    };
    let result = JitSlot::Root(3);
    let caller = JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([Root(0), Root(1), Root(1), Root(1)]),
            operands: Box::new([1]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![],
        param_count: 0,
        ref_count: 2,
        refs: tag_slots(2),
        outgoing_refs: 1,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![
                // The explicit argument is frozen before its local is replaced.
                StageRoot { dst: 2, src: 1 },
                CopyRoot { dst: 2, src: 0 },
                Dispatch(Box::new(ClosureDispatch {
                    call: CallSite {
                        pc: 4,
                        self_tail: false,
                        target: CallTarget::Closure(0),
                        args,
                        result,
                    },
                    signature: Some(7),
                    arms: Box::new([DirectCall {
                        pc: 4,
                        target: 2,
                        slot: None,
                        scalar_receiver: false,
                        captures: Some(ClosureInputs {
                            receiver: 0,
                            refs: 0,
                            scalars: 1,
                            dispatch_tag: 64,
                        }),
                        args,
                        result,
                    }]),
                })),
            ],
            terminator: Return {
                pc: 6,
                value: result,
            },
        }],
    };
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(leaf), Some(caller), Some(framed)],
            JitTargets::Eager(3),
            &CancellationToken::default(),
        )
        .unwrap();
    let (function, peak) = image.entry(0).unwrap().leaf().unwrap();
    let caller = image.entry(1).unwrap();
    assert_eq!(
        image.assumptions(1).unwrap(),
        &[Assumption::Private(2)],
        "framed prediction must survive"
    );
    let entry = caller.select(true);
    let empty = [JitLeafBinding::default(); 64];
    let captured = ptr::without_provenance_mut(5);
    let explicit = ptr::without_provenance_mut(9);
    let mut rows = [JitClosureRow::default(); 66];
    rows[65] = JitClosureRow { image: 11, row: 1 };
    let current = JitCapacity::CURRENT;
    for (flag, signature, count, permission, image, expected) in [
        (1, 7, 66, current, 11, Some(captured)),
        (0, 7, 66, current, 11, Some(explicit)),
        (1, 8, 66, current, 11, None),
        (1, 7, 65, current, 11, None),
        (1, 7, 66, JitCapacity::INACTIVE, 11, None),
        // The same live tag and signature still name this unframed leaf.
        (1, 7, 66, current, 12, Some(captured)),
        // Closure tags are not ordinary stable slots.
        (1, 7, 66, JitCapacity::RETAINED, 12, None),
    ] {
        let mut page = empty;
        page[1] = JitLeafBinding {
            function: Some(function),
            body: 0,
            signature,
        };
        let pages = [empty.as_ptr().cast(), page.as_ptr().cast()];
        // Tag 65, one root followed by one packed Boolean.
        let mut closure = [(65 << 16) | (1 << 32) | (1 << 48), captured as u64, flag];
        let owner = closure.as_mut_ptr().cast();
        let mut roots = [owner, explicit, ptr::null_mut()];
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            closure_rows: rows.as_ptr(),
            closure_row_count: rows.len(),
            ..JitBanks::default()
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
        ctx.stack_limit = 0;
        ctx.binding_stack_bound = peak;
        ctx.capacity = permission;
        ctx.closures = pages.as_ptr();
        ctx.closure_count = count;
        ctx.closure_image = image;
        let mut out = UNWRITTEN;
        // SAFETY: both pages, the live closure and the caller's staged
        // window survive the invocation. No ordinary bindings are installed.
        let status = unsafe { entry.invoke(&mut ctx, [].as_ptr(), &mut out) };
        assert_eq!(out, UNWRITTEN);
        if let Some(value) = expected {
            assert_eq!((status, ctx.return_pc), (JIT_STATUS_OK, 6));
            assert_eq!(ctx.direct_entries, counted_private(1));
            assert_eq!(roots, [owner, value, ptr::null_mut()]);
        } else {
            assert_eq!((status, ctx.direct_entries), (JIT_STATUS_ENGINE_FAULT, 0));
            assert_eq!(roots, [owner, owner, explicit]);
        }
    }
}
