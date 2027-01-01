use super::*;
use crate::jit::compact::plan;
use kagari_codegen::compact::graph::{Binding, Graph, OptConfig};
use kagari_exec::jit::{
    Assumption, DirectCall, JitInstruction::Direct, ScalarTerminator::Select, Selection,
};
#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
use std::num::NonZeroUsize;

#[test]
fn standalone_columns_keep_both_destinations_and_the_unmodified_default() {
    let inputs = [(-2, -128, 127), (i32::MIN, -70_000, 80_000)];
    let bodies = || {
        [0, 1].map(|id| {
            let (low, lo, hi) = inputs[id];
            JitBody {
                group_result: None,
                scalar_receiver: false,
                export_leaf: None,
                ssa: scalars(&[0, 0, 1, 1]),
                overflow: Default::default(),
                slots: vec![I32, I32],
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
                        terminator: Select(Box::new(Selection {
                            slot: 0,
                            low,
                            dst: [1, 2],
                            target: 1,
                            default: 2,
                            site: (id, 0),
                            values: Box::new([lo, hi, lo, hi, 2]),
                        })),
                    },
                    JitBlock {
                        parameters: Default::default(),
                        staged_entry: 0,
                        instructions: vec![Numeric {
                            pc: 14,
                            op: ScalarOperation::Integer {
                                domain: IntegerType::I32,
                                op: IntegerBinaryOp::Add,
                            },
                            dst: 3,
                            lhs: Slot(1),
                            rhs: Some(Slot(2)),
                        }],
                        terminator: Return {
                            pc: 15,
                            value: JitSlot::Scalar(3),
                        },
                    },
                    JitBlock {
                        parameters: Default::default(),
                        staged_entry: 0,
                        instructions: vec![],
                        terminator: Return {
                            pc: 16,
                            value: JitSlot::Scalar(0),
                        },
                    },
                ],
            }
        })
    };

    check_absorbed_column(bodies());

    // The machine object may contain local control flow, never an
    // unresolved external reference to a JIT data allocation.
    #[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
    {
        let object = CraneliftBackend::for_aot()
            .unwrap()
            .emit_compact_object(
                bodies().map(Some).into(),
                NonZeroUsize::new(2).unwrap(),
                &[],
                &CancellationToken::default(),
            )
            .unwrap();
        assert!(matches!(object.bodies.as_slice(), [Some(_), Some(_)]));
    }

    let mut owner = host_module();
    for (entry, (low, lo, hi)) in compile(&mut owner, bodies()).into_iter().zip(inputs) {
        for (k, expected) in [
            (low.wrapping_sub(1), low.wrapping_sub(1)),
            (low, 2 * lo),
            (low + 1, 2 * hi),
            (low + 2, 2 * lo),
            (low + 3, 2 * hi),
            (low + 4, 4),
            (low + 5, low + 5),
            (i32::MAX, i32::MAX),
        ] {
            assert_eq!(
                invoke(entry, &[k as u64], None),
                (JIT_STATUS_OK, expected as u64, vec![])
            );
        }
    }
}

fn check_absorbed_column([mut caller, mut callee]: [JitBody; 2]) {
    let Select(column) = &mut callee.blocks[0].terminator else {
        unreachable!()
    };
    let mut values = vec![0; 128];
    values[..2].copy_from_slice(&column.values[..2]);
    values[127] = i32::MAX;
    column.values = values.into_boxed_slice();
    caller.outgoing_scalars = 1;
    caller.ssa = NativeSsa {
        operands: Box::new([0]),
        ..scalars(&[0, 1])
    };
    caller.blocks = vec![JitBlock {
        parameters: Default::default(),
        staged_entry: 0,
        instructions: vec![Direct(Box::new(DirectCall {
            scalar_receiver: false,
            slot: None,
            captures: None,
            pc: 3,
            target: 1,
            result: JitSlot::Scalar(1),
            args: CallArgs {
                deferred: false,
                ref_base: 0,
                roots: 0,
                scalars: ScalarSnapshot {
                    base: 2,
                    first: 0,
                    count: 1,
                },
            },
        }))],
        terminator: Return {
            pc: 5,
            value: JitSlot::Scalar(1),
        },
    }];
    let backend = CraneliftBackend::for_host().unwrap();
    let cancel = CancellationToken::default();
    let graph = [Some(caller), Some(callee)];
    assert!(
        backend
            .compile_jit(&graph, JitTargets::Eager(3), &cancel)
            .is_err()
    );
    // Check the module data separately. A switch fallback would also
    // produce the correct values without using the intended table.
    {
        let mut owner = host_module();
        let module = owner.0.get_mut().unwrap().as_mut().unwrap();
        let optimized =
            Graph::optimized(&graph, OptConfig::default(), Binding::Current, &cancel).unwrap();
        plan::prepare(module, &optimized, JitTargets::Eager(1), true, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(module.declarations().get_data_objects().count(), 1);
    }
    let image = backend
        .compile_jit(&graph, JitTargets::Eager(1), &cancel)
        .unwrap();
    let entry = image.entry(0).unwrap();
    assert_eq!(image.assumptions(0).unwrap(), &[Assumption::Binding(1)]);
    assert!(image.entry(1).is_none());
    assert!(image.functions().iter().all(|f| f.body == 0));
    assert!(
        image
            .functions()
            .iter()
            .any(|f| f.positions.iter().any(|p| p.body == 1 && p.word == 14))
    );
    for (key, expected) in [
        (i32::MIN, -140_000i32),
        (i32::MIN + 1, 160_000),
        (11, 11),
        (i32::MIN + 127, 0),
    ] {
        let mut ctx = isolated_context(ptr::null_mut());
        ctx.capacity = JitCapacity::CURRENT;
        let mut out = UNWRITTEN;
        // SAFETY: The single scalar input and output outlive the synchronous call.
        let status = unsafe { entry.select(true).invoke(&mut ctx, &(key as u64), &mut out) };
        if key == i32::MIN + 127 {
            assert_eq!(
                (status, out),
                (JitTrap::Overflow.status(14).unwrap(), UNWRITTEN)
            );
        } else {
            assert_eq!((status, out), (JIT_STATUS_OK, expected as u64));
        }
    }
}

#[test]
fn switch_chain_keeps_each_predecessors_arguments_and_first_match() {
    // The first two tables share a destination with distinct incoming
    // constants. The third can only see misses, including holes above 2^32.
    let low = u64::MAX - 6;
    let mut joins = Vec::new();
    let mut result = BlockParams::default();
    result.push(&mut joins, &[0, 1], 3, [1, 2]);
    let block = |instructions, terminator| JitBlock {
        instructions,
        terminator,
        parameters: BlockParams::default(),
        staged_entry: 0,
    };
    let body = JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            joins: joins.into_boxed_slice(),
            ..scalars(&[0, 1, 1, 1])
        },
        overflow: Default::default(),
        slots: vec![U64, U64],
        param_count: 1,
        ref_count: 0,
        refs: Box::new([]),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![
            block(
                vec![Constant { dst: 1, bits: 11 }],
                Switch {
                    slot: 0,
                    cases: vec![(low, 3), (low + 2, 3)],
                    default: 1,
                },
            ),
            block(
                vec![Constant { dst: 2, bits: 22 }],
                Switch {
                    slot: 0,
                    cases: vec![(low + 3, 3), (u64::MAX, 3)],
                    default: 2,
                },
            ),
            block(
                vec![],
                Switch {
                    slot: 0,
                    cases: vec![(low, 4), (low + 1, 4)],
                    default: 5,
                },
            ),
            JitBlock {
                parameters: result,
                ..block(
                    vec![],
                    Return {
                        pc: 3,
                        value: JitSlot::Scalar(3),
                    },
                )
            },
            block(
                vec![],
                Return {
                    pc: 4,
                    value: JitSlot::Scalar(0),
                },
            ),
            block(vec![], Trap { pc: 5 }),
        ],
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
    let trap = JitTrap::Trap.status(5).unwrap();
    for (key, status, value, pc) in [
        (low, JIT_STATUS_OK, 11, 3),
        (low + 1, JIT_STATUS_OK, low + 1, 4),
        (low + 3, JIT_STATUS_OK, 22, 3),
        (u64::MAX, JIT_STATUS_OK, 22, 3),
        (low + 4, trap, UNWRITTEN, usize::MAX),
        (low & u64::from(u32::MAX), trap, UNWRITTEN, usize::MAX),
    ] {
        let mut ctx = isolated_context(ptr::null_mut());
        let mut out = UNWRITTEN;
        // SAFETY: the image and both words outlive this scalar-only invocation.
        let actual = unsafe { entry.invoke(&mut ctx, &key, &mut out) };
        assert_eq!((actual, out, ctx.return_pc), (status, value, pc));
    }
}
