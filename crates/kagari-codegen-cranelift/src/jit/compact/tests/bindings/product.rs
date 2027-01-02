use super::*;
use kagari_codegen::compact::guards::Guards;
use kagari_exec::{
    abi::representation::builtin_representation,
    jit::{BodyLayouts, ComponentHome, GroupResult},
    layout::{StructFieldLayout, StructLayout, logical::Applications, storage::StorageLayouts},
};
use kagari_types::visibility::Visibility;
use std::sync::Arc;

fn body(fields: [BuiltinType; 2], read_index: u32, first: u16) -> JitBody {
    let cancel = CancellationToken::default();
    let declaration = DefinitionId::root(ModuleIdentity::single_file("product.kgr"))
        .unwrap()
        .child(DefinitionKind::Struct, "Pair", 0)
        .unwrap();
    let record = StructLayout {
        fields: ["a", "b"]
            .into_iter()
            .zip(fields)
            .map(|(name, ty)| StructFieldLayout {
                visibility: Visibility::Public,
                declaration: declaration.child(DefinitionKind::Field, name, 0).unwrap(),
                name: name.into(),
                ty: Ty::builtin(ty),
                mutable: false,
            })
            .collect(),
        declaration,
        arguments: vec![],
        is_value: true,
    };
    let element = record.application();
    let values = Applications::derive(
        [element.clone()].into_iter(),
        |_| Some(&record),
        |_| None,
        [].into_iter(),
        &cancel,
    )
    .unwrap();
    let storage = StorageLayouts::default()
        .with_products(&values, &cancel)
        .unwrap();
    let layout = storage.shared_product(&element).unwrap();
    let access = |pc, kind, result, first, count| Primitive {
        pc,
        kind,
        result,
        args: CallArgs {
            deferred: true,
            ref_base: 3,
            roots: 1,
            scalars: ScalarSnapshot {
                base: 7,
                first,
                count,
            },
        },
    };
    // An unrelated staged root precedes the deferred receiver. Both the
    // incoming components and the read definitions have reversed SSA IDs.
    let homes = [
        Scalar(0),
        Scalar(1),
        Scalar(2),
        Scalar(3),
        Root(0),
        Scalar(first + 1),
        Scalar(first),
    ];
    let value = JitSlot::Group(ScalarGroup::Two([6, 5]), None);
    let instructions = vec![
        StageRoot { src: 4, dst: 2 },
        access(
            3,
            InstalledOp::WriteProduct {
                element: element.clone(),
                layout: Arc::clone(layout),
            },
            JitSlot::Empty,
            2,
            3,
        ),
        access(
            5,
            InstalledOp::ReadProduct {
                element: element.clone(),
                layout: Arc::clone(layout),
            },
            value,
            0,
            1,
        ),
    ];
    let [a, b] = fields.map(builtin_representation);
    let group = ComponentHome {
        logical: 1,
        first,
        layout: values.transport(&element, true, 2).unwrap(),
    };
    JitBody {
        group_result: Some(GroupResult {
            words: ScalarGroup::Two([a, b]),
            root: false,
        }),
        scalar_receiver: false,
        export_leaf: None,
        overflow: Default::default(),
        slots: vec![U64, U64, b, a, a, b],
        param_count: 4,
        ref_count: 1,
        refs: Box::new([
            SlotType::Value(buffer(element.clone())),
            SlotType::Value(element),
        ]),
        outgoing_refs: 2,
        outgoing_scalars: 4,
        ssa: NativeSsa {
            applications: Some(Arc::new(BodyLayouts {
                values: Arc::new(values),
                groups: Box::new([group]),
            })),
            homes: homes.into(),
            operands: Box::new([read_index, 4, 0, 3, 2, 4]),
            ..Default::default()
        },
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions,
            terminator: Return { pc: 7, value },
        }],
    }
}

#[test]
fn installed_product_checks_permission_and_replays_the_remapped_window() {
    let body = body([BuiltinType::I16, BuiltinType::F32], 0, 4);
    let cancel = CancellationToken::default();
    assert!(Guards::derive(&body, &cancel).unwrap().in_range(5));
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&[Some(body)], JitTargets::Eager(1), &cancel)
        .unwrap();
    let entry = image.entry(0).unwrap();
    let signed = (-128i64) as u64;
    let float = 0x7fc0_1234;
    for (current, index, expected) in [
        (false, 9, JIT_STATUS_ENGINE_FAULT),
        (
            true,
            (1 << 32) + 9,
            JitTrap::ArrayIndexOutOfBounds.status(3).unwrap(),
        ),
        (true, 9, JIT_STATUS_OK),
    ] {
        // Thirteen eight-byte payloads, then the occupancy of slots 7, 8 and 12.
        let mut object = [0u64; 16];
        object[0] =
            (13 << 32) | ((ArrayKind::Product as u64) << 16) | (u64::from(heap::ARRAY) << 8);
        object[1] = (1 << 63) | 8;
        object[15] = 0x1180;
        let mut expected_object = object;
        let owner = object.as_mut_ptr().cast();
        let mut roots = [owner, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()];
        let mut scalars = [UNWRITTEN; 10];
        let inputs = [index, 0, float, signed];
        scalars[..4].copy_from_slice(&inputs);
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
            ..Default::default()
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
        ctx.capacity = if current {
            JitCapacity::CURRENT
        } else {
            JitCapacity::RETAINED
        };
        let mut out = [UNWRITTEN; 3];
        // SAFETY: both entries borrow the complete banks, live Buffer and grouped output.
        let actual = unsafe {
            entry
                .select(current)
                .invoke(&mut ctx, inputs.as_ptr(), out.as_mut_ptr())
        };
        assert_eq!(actual, expected);
        let success = actual == JIT_STATUS_OK;
        if success {
            expected_object[11] = (float << 32) | 0xff80;
            expected_object[15] = 0x1380;
        }
        assert_eq!(object, expected_object);
        assert_eq!(ctx.return_pc, if success { 7 } else { usize::MAX });
        assert_eq!(
            out,
            if success {
                [signed, float, 2]
            } else {
                [UNWRITTEN; 3]
            }
        );
        assert_eq!(roots[2], if success { ptr::null_mut() } else { owner });
        assert_eq!(roots[3], if current { ptr::null_mut() } else { owner });
        assert_eq!(
            scalars[6..],
            if current {
                [UNWRITTEN; 4]
            } else {
                [UNWRITTEN, index, signed, float]
            }
        );
    }
}

#[test]
fn product_read_checks_vacancy_before_exit_and_preserves_aliased_index() {
    #[repr(C)]
    struct Trace {
        banks: JitBanks,
        sites: Vec<usize>,
        homes: Vec<[u64; 2]>,
        stop: usize,
    }

    unsafe extern "C" fn poll(runtime: *mut c_void, site: usize) -> i32 {
        // SAFETY: each invocation lends the trace and both initialized homes.
        let trace = unsafe { &mut *runtime.cast::<Trace>() };
        trace.sites.push(site);
        trace
            .homes
            .push(unsafe { trace.banks.scalars.add(1).cast::<[u64; 2]>().read() });
        if site == instruction(5) && trace.sites.len() == trace.stop {
            JIT_STATUS_CANCELLED
        } else {
            JIT_STATUS_OK
        }
    }

    // Result SSA ids 6 and 5 reuse the homes of the read index and second input.
    let mut body = body([BuiltinType::U64; 2], 1, 1);
    body.blocks[0]
        .instructions
        .insert(2, StageRoot { src: 4, dst: 2 });
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body)],
            JitTargets::Eager(1),
            &CancellationToken::default(),
        )
        .unwrap();
    let entry = image.entry(0).unwrap().select(true);
    let bounds = JitTrap::ArrayIndexOutOfBounds.status(5).unwrap();
    let hole = JitTrap::Trap.status(5).unwrap();
    for (read, stop, fault) in [
        (1, 3, JIT_STATUS_OK),
        (0, 3, hole),
        ((1 << 32) + 1, 3, bounds),
        (u64::MAX, 2, bounds),
        (1, 0, JIT_STATUS_OK),
    ] {
        let header =
            (2 << 32) | ((ArrayKind::Product as u64) << 16) | (u64::from(heap::ARRAY) << 8);
        let mut object = [header, (1 << 63) | 16, 0, 0, 0, 0, 0];
        let owner = object.as_mut_ptr().cast();
        let mut roots = [owner, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()];
        let inputs = [1, read, 22, 11];
        let mut scalars = [UNWRITTEN; 10];
        scalars[..4].copy_from_slice(&inputs);
        let mut trace = Trace {
            banks: JitBanks {
                roots: roots.as_mut_ptr(),
                scalars: scalars.as_mut_ptr(),
                ..Default::default()
            },
            sites: vec![],
            homes: vec![],
            stop,
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut trace).cast());
        ctx.capacity = JitCapacity::CURRENT;
        ctx.cancel_flag = &REQUESTED;
        ctx.poll = poll;
        let mut out = [UNWRITTEN; 3];
        // SAFETY: the live two-element Product has a bitmap and complete banks.
        let status = unsafe { entry.invoke(&mut ctx, inputs.as_ptr(), out.as_mut_ptr()) };
        let polls = if !EXECUTION_CANCELLATION {
            0
        } else if fault == JIT_STATUS_OK {
            3
        } else {
            2
        };
        let expected = if stop != 0 && stop == polls {
            JIT_STATUS_CANCELLED
        } else {
            fault
        };
        assert_eq!(
            trace.sites,
            [instruction(3), instruction(5), instruction(5)][..polls]
        );
        assert_eq!(trace.homes, vec![[read, 22]; polls]);
        assert_eq!(status, expected);
        assert_eq!(&object[4..], &[11, 22, 2]);
        if status == JIT_STATUS_OK {
            assert_eq!((ctx.return_pc, out), (7, [11, 22, 2]));
            assert_eq!(roots[2], ptr::null_mut());
        } else {
            assert_eq!((ctx.return_pc, out), (usize::MAX, [UNWRITTEN; 3]));
            assert_eq!(&scalars[..4], &inputs);
            assert_eq!(roots[2], owner);
        }
    }
}

#[test]
fn zero_stride_product_commits_one_bit_before_a_later_hole_fault() {
    unsafe extern "C" fn cancel_write(_: *mut c_void, site: usize) -> i32 {
        if site == instruction(3) {
            JIT_STATUS_CANCELLED
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }

    let body = body([BuiltinType::Unit; 2], 1, 4);
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(body)],
            JitTargets::Eager(1),
            &CancellationToken::default(),
        )
        .unwrap();
    let entry = image.entry(0).unwrap().select(true);
    let header = (13 << 32) | ((ArrayKind::Product as u64) << 16) | (u64::from(heap::ARRAY) << 8);
    for (read, stop) in [(7, false), (8, false), (8, true)] {
        let mut object = [header, 1 << 63, 0x0201];
        let mut roots = [
            object.as_mut_ptr().cast(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        ];
        let mut scalars = [0; 10];
        scalars[..2].copy_from_slice(&[7, read]);
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
            ..Default::default()
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
        ctx.capacity = JitCapacity::CURRENT;
        if stop {
            ctx.cancel_flag = &REQUESTED;
            ctx.poll = cancel_write;
        }
        let mut out = [UNWRITTEN; 3];
        // SAFETY: the live zero-stride Buffer has two bitmap bytes and complete banks.
        let actual = unsafe { entry.invoke(&mut ctx, [7, read, 0, 0].as_ptr(), out.as_mut_ptr()) };
        if EXECUTION_CANCELLATION && stop {
            assert_eq!(
                (actual, object),
                (JIT_STATUS_CANCELLED, [header, 1 << 63, 0x0201])
            );
            continue;
        }
        assert_eq!(object, [header, 1 << 63, 0x0281]);
        if read == 7 {
            assert_eq!((actual, out), (JIT_STATUS_OK, [0, 0, 2]));
        } else {
            assert_eq!(
                (actual, out),
                (JitTrap::Trap.status(5).unwrap(), [UNWRITTEN; 3])
            );
        }
    }
}
