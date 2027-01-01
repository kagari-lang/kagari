use super::*;
use kagari_exec::jit::LeafExport;

// Only the last declaration captures by value. All the other carriers are
// cells, even though their payloads are Host-free scalars.
fn projected(
    count: u32,
    forwarded: &[u32],
    sites: usize,
    reload_last: bool,
) -> Vec<Option<JitBody>> {
    let int = Ty::builtin(I32);
    let callback = Ty::new(TyKind::Function {
        params: vec![],
        result: Box::new(int.clone()),
    });
    let mut fixture = Fixture::new();
    let mut apply = fixture.script(0, "apply", vec![callback.clone()], int.clone());
    apply.refs.push(SlotType::Value(callback.clone()));
    apply.scalars.push(SlotType::Value(int.clone()));
    let call = Operands::CallClosure {
        receiver: 0,
        ref_base: 0,
        scalar_base: 0,
        result: ResultSlot::Scalar(0),
    };
    for _ in 0..sites {
        apply.emit(Opcode::CallClosure, call);
    }
    apply.emit(Opcode::ReturnScalar, Operands::A { a: 0 });
    fixture.body(apply);
    for id in 1..=count {
        let mut body = fixture.script(0, &format!("body{id}"), vec![], int.clone());
        body.role = BodyRole::Captured;
        body.scalars.push(SlotType::Value(int.clone()));
        if id == count {
            body.emit(Opcode::CaptureScalar, Operands::A { a: 0 });
        } else {
            body.refs.push(SlotType::Cell(int.clone()));
            body.emit(Opcode::CaptureRef, Operands::A { a: 0 });
            body.emit(Opcode::ReadCellScalar, Operands::Ab { a: 0, b: 0 });
        }
        body.emit(Opcode::ReturnScalar, Operands::A { a: 0 });
        fixture.body(body);
    }
    if reload_last {
        // Only the formal supplies a prediction for the opaque load.
        let mut relay = fixture.script(0, "relay", vec![callback.clone()], int.clone());
        relay.refs = vec![
            SlotType::Value(callback.clone()),
            SlotType::Cell(callback.clone()),
        ];
        relay.scalars.push(SlotType::Value(int.clone()));
        relay.max_out_refs = 1;
        relay.emit(Opcode::MakeCellRef, Operands::Ab { a: 1, b: 0 });
        relay.emit(Opcode::ReadCellRef, Operands::Ab { a: 1, b: 0 });
        relay.emit(Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 0 });
        relay.emit(
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base: 2,
                scalar_base: 0,
                result: ResultSlot::Scalar(0),
                target: 0,
            },
        );
        relay.emit(Opcode::ReturnScalar, Operands::A { a: 0 });
        fixture.body(relay);
    }
    if !forwarded.is_empty() {
        let mut run = fixture.script(0, "run", vec![int.clone()], int.clone());
        run.refs = vec![SlotType::Value(callback), SlotType::Cell(int.clone())];
        run.scalars.push(SlotType::Value(int));
        run.max_out_refs = 1;
        run.max_out_scalars = 1;
        run.emit(Opcode::MakeCellScalar, Operands::Ab { a: 1, b: 0 });
        for &target in forwarded {
            let (ref_base, scalar_base) = if target == count {
                run.emit(Opcode::MoveToOutScalar, Operands::Ab { a: 1, b: 0 });
                (0, 1)
            } else {
                run.emit(Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 1 });
                (2, 0)
            };
            run.emit(
                Opcode::MakeClosure,
                Operands::MakeClosure {
                    ref_base,
                    scalar_base,
                    dst: 0,
                    target,
                },
            );
            run.emit(Opcode::MoveToOutRef, Operands::Ab { a: 2, b: 0 });
            run.emit(
                Opcode::CallDirect,
                Operands::CallDirect {
                    ref_base: 2,
                    scalar_base: 0,
                    result: ResultSlot::Scalar(0),
                    target: if reload_last && target == count {
                        count + 1
                    } else {
                        0
                    },
                },
            );
        }
        run.emit(Opcode::CallClosure, call);
        run.emit(Opcode::ReturnScalar, Operands::A { a: 0 });
        fixture.body(run);
    }
    let cancel = CancellationToken::default();
    project_image(&fixture.seal(&cancel), &cancel).unwrap()
}

fn check_dispatch(image: &[Option<JitBody>], count: u32, sites: usize, expected: &[usize]) {
    let caller = image[0].as_ref().unwrap();
    let calls = &caller.blocks[0].instructions;
    assert_eq!(calls.len(), sites);
    for op in calls {
        let JitInstruction::Dispatch(group) = op else {
            panic!("{op:?}")
        };
        assert_eq!(group.call.target, CallTarget::Closure(0));
        assert_eq!(
            group.arms.iter().map(|arm| arm.target).collect::<Vec<_>>(),
            expected
        );
        for arm in &group.arms {
            assert_eq!(arm.pc, group.call.pc as usize);
            assert_eq!(arm.result, group.call.result);
            assert_eq!(arm.slot, None);
            let scalar = arm.target == count as usize;
            assert_eq!(
                arm.captures,
                Some(ClosureInputs {
                    receiver: 0,
                    refs: u16::from(!scalar),
                    scalars: u16::from(scalar),
                    dispatch_tag: 0,
                })
            );
        }
        assert_eq!(group.signature.is_some(), expected.len() < count as usize);
        for id in 1..=count {
            let body = image[id as usize].as_ref().unwrap();
            assert_eq!(
                body.export_leaf,
                group.signature.map(|signature| LeafExport::Closure {
                    signature,
                    tag: 0,
                    refs: u16::from(id != count),
                    scalars: u16::from(id == count),
                })
            );
        }
    }
}

#[test]
fn signature_ranks_before_overflow_and_exports_every_miss() {
    for count in [8, 9, 10] {
        let image = projected(count, &[], 1, false);
        check_dispatch(&image, count, 1, &[count as usize, 1, 2, 3, 4, 5, 6, 7]);
    }
}

#[test]
fn incoming_rank_is_independent_of_arrival_and_shared_across_sites() {
    for ids in [
        [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        [10, 9, 8, 7, 6, 5, 4, 3, 2, 1],
    ] {
        let image = projected(10, &ids, 2, false);
        check_dispatch(&image, 10, 2, &[10, 1, 2, 3, 4, 5, 6, 7]);
    }
}

#[test]
fn forwarded_cell_beats_unrelated_value_capture_but_is_not_exact() {
    let image = projected(8, &[7], 1, false);
    check_dispatch(&image, 8, 1, &[7, 8, 1, 2, 3, 4, 5, 6]);
    let image = projected(10, &[9], 1, false);
    check_dispatch(&image, 10, 1, &[9]);
    let run = image.last().unwrap().as_ref().unwrap();
    let Some(JitInstruction::Direct(site)) = run.blocks[0].instructions.last() else {
        panic!("exact constructor must bypass prediction");
    };
    assert_eq!((site.target, site.captures.unwrap().refs), (9, 1));
}

#[test]
fn ssa_outweighs_but_does_not_exclude_an_opaque_prediction() {
    let image = projected(9, &[9, 8], 1, true);
    check_dispatch(&image, 9, 1, &[8, 9]);
    let image = projected(9, &[9, 8, 7, 6, 5, 4, 3, 2, 1], 1, true);
    check_dispatch(&image, 9, 1, &[1, 2, 3, 4, 5, 6, 7, 8]);
}
