use super::*;
use kagari_exec::jit::{ScalarTerminator::Select, Selection};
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
                            fits: false,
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
