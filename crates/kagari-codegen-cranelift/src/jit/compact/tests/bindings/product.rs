use super::*;
use kagari_codegen::compact::guards::Guards;
use kagari_exec::{
    abi::representation::builtin_representation,
    jit::{BodyLayouts, ComponentHome, GroupResult},
    layout::{StructFieldLayout, StructLayout, logical::Applications, storage::StorageLayouts},
};
use kagari_types::visibility::Visibility;
use std::sync::Arc;

fn body(fields: [BuiltinType; 2], read_index: u32) -> JitBody {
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
    let mut homes = vec![Scalar(0), Scalar(1), Scalar(2), Scalar(3), Root(0)];
    let mut instructions = vec![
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
    ];
    let [a, b] = fields.map(builtin_representation);
    let (group_result, value) = if EXECUTION_CANCELLATION {
        // Only writes can be installed when reads require an exit poll.
        (None, JitSlot::Empty)
    } else {
        homes.extend([Scalar(5), Scalar(4)]);
        let result = JitSlot::Group(ScalarGroup::Two([6, 5]), None);
        instructions.push(access(
            5,
            InstalledOp::ReadProduct {
                element: element.clone(),
                layout: Arc::clone(layout),
            },
            result,
            0,
            1,
        ));
        (
            Some(GroupResult {
                words: ScalarGroup::Two([a, b]),
                root: false,
            }),
            result,
        )
    };
    let group = ComponentHome {
        logical: 1,
        first: 4,
        layout: values.transport(&element, true, 2).unwrap(),
    };
    JitBody {
        group_result,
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
    let body = body([BuiltinType::I16, BuiltinType::F32], 0);
    let cancel = CancellationToken::default();
    if !EXECUTION_CANCELLATION {
        assert!(Guards::derive(&body, &cancel).unwrap().in_range(5));
    }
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
            if success && !EXECUTION_CANCELLATION {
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
fn zero_stride_product_commits_one_bit_before_a_later_hole_fault() {
    unsafe extern "C" fn cancel_write(_: *mut c_void, site: usize) -> i32 {
        if site == instruction(3) {
            JIT_STATUS_CANCELLED
        } else {
            JIT_STATUS_ENGINE_FAULT
        }
    }

    let body = body([BuiltinType::Unit; 2], 1);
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
    for read in [7, 8] {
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
        if read == 8 {
            ctx.cancel_flag = &REQUESTED;
            ctx.poll = cancel_write;
        }
        let mut out = [UNWRITTEN; 3];
        // SAFETY: the live zero-stride Buffer has two bitmap bytes and complete banks.
        let actual = unsafe { entry.invoke(&mut ctx, [7, read, 0, 0].as_ptr(), out.as_mut_ptr()) };
        if EXECUTION_CANCELLATION && read == 8 {
            assert_eq!(
                (actual, object),
                (JIT_STATUS_CANCELLED, [header, 1 << 63, 0x0201])
            );
            continue;
        }
        assert_eq!(object, [header, 1 << 63, 0x0281]);
        if EXECUTION_CANCELLATION {
            assert_eq!(actual, JIT_STATUS_OK);
        } else if read == 7 {
            assert_eq!((actual, out), (JIT_STATUS_OK, [0, 0, 2]));
        } else {
            assert_eq!(
                (actual, out),
                (JitTrap::Trap.status(5).unwrap(), [UNWRITTEN; 3])
            );
        }
    }
}
